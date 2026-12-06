import XCTest
@testable import VesperCore

final class CalendarTests: XCTestCase {
    private static var utcCalendar: Calendar {
        var cal = Calendar(identifier: .gregorian)
        cal.timeZone = TimeZone(secondsFromGMT: 0)!
        return cal
    }

    // MARK: - CalendarLogic Tests

    func testFormatTimeRange() {
        let utc = TimeZone(secondsFromGMT: 0)!
        XCTAssertEqual(
            CalendarLogic.formatTimeRange(
                startISO: "2026-11-29T09:00:00Z",
                endISO: "2026-11-29T10:30:00Z",
                allDay: true,
                timeZone: utc
            ),
            "All day"
        )
        XCTAssertEqual(
            CalendarLogic.formatTimeRange(
                startISO: "2026-11-29T09:00:00Z",
                endISO: "2026-11-29T10:30:00Z",
                allDay: false,
                timeZone: utc
            ),
            "9:00 AM \u{2013} 10:30 AM"
        )
        XCTAssertEqual(
            CalendarLogic.formatTimeRange(
                startISO: "2026-11-29T14:15:00Z",
                endISO: "",
                allDay: false,
                timeZone: utc
            ),
            "2:15 PM"
        )
        XCTAssertEqual(
            CalendarLogic.formatTimeRange(
                startISO: "",
                endISO: "",
                allDay: false,
                timeZone: utc
            ),
            "—"
        )
    }

    func testGroupEventsByDayOrdersChronologicallyAndAllDayFirst() {
        let cal = Self.utcCalendar
        let events: [CalendarEvent] = [
            CalendarEvent(
                id: "ev-3",
                title: "Afternoon Review",
                startAt: "2026-11-29T15:00:00Z",
                endAt: "2026-11-29T16:00:00Z",
                allDay: false
            ),
            CalendarEvent(
                id: "ev-next",
                title: "Monday Planning",
                startAt: "2026-11-30T09:00:00Z",
                endAt: "2026-11-30T10:00:00Z",
                allDay: false
            ),
            CalendarEvent(
                id: "ev-1",
                title: "Standup",
                startAt: "2026-11-29T09:00:00Z",
                endAt: "2026-11-29T09:30:00Z",
                allDay: false
            ),
            CalendarEvent(
                id: "ev-allday",
                title: "Company Offsite",
                startAt: "2026-11-29T00:00:00Z",
                endAt: "2026-11-30T00:00:00Z",
                allDay: true
            ),
        ]

        let grouped = CalendarLogic.groupEventsByDay(events, calendar: cal)
        XCTAssertEqual(grouped.map(\.dayKey), ["2026-11-29", "2026-11-30"])
        XCTAssertEqual(grouped[0].events.map(\.id), ["ev-allday", "ev-1", "ev-3"])
        XCTAssertEqual(grouped[1].events.map(\.id), ["ev-next"])
    }

    func testFormatDayHeader() {
        let cal = Self.utcCalendar
        let now = APIDate.parse("2026-11-29T12:00:00Z")!

        XCTAssertEqual(CalendarLogic.formatDayHeader("2026-11-29", now: now, calendar: cal), "Today \u{00B7} Sun, Nov 29")
        XCTAssertEqual(CalendarLogic.formatDayHeader("2026-11-30", now: now, calendar: cal), "Tomorrow \u{00B7} Mon, Nov 30")
        XCTAssertEqual(CalendarLogic.formatDayHeader("2026-11-28", now: now, calendar: cal), "Yesterday \u{00B7} Sat, Nov 28")
        XCTAssertEqual(CalendarLogic.formatDayHeader("2026-12-03", now: now, calendar: cal), "Thu, Dec 3")
    }

    func testPartitionReminders() {
        let cal = Self.utcCalendar
        let now = APIDate.parse("2026-11-29T14:00:00Z")!

        let reminders: [CalendarReminder] = [
            CalendarReminder(id: "r-overdue-yesterday", title: "File expenses", dueAt: "2026-11-28T17:00:00Z", priority: 1, completed: false),
            CalendarReminder(id: "r-overdue-morning", title: "Call dentist", dueAt: "2026-11-29T10:00:00Z", priority: 5, completed: false),
            CalendarReminder(id: "r-completed-past", title: "Morning run", dueAt: "2026-11-29T08:00:00Z", priority: 0, completed: true),
            CalendarReminder(id: "r-today-evening", title: "Prep slides", dueAt: "2026-11-29T18:00:00Z", priority: 1, completed: false),
            CalendarReminder(id: "r-upcoming", title: "Book flights", dueAt: "2026-12-02T09:00:00Z", priority: 0, completed: false),
            CalendarReminder(id: "r-nodue-low", title: "Organize desk", dueAt: nil, priority: 0, completed: false),
            CalendarReminder(id: "r-nodue-high", title: "Renew passport", dueAt: nil, priority: 1, completed: false),
        ]

        let result = CalendarLogic.partitionReminders(reminders, now: now, calendar: cal)
        XCTAssertEqual(result.overdue.map(\.id), ["r-overdue-yesterday", "r-overdue-morning"])
        XCTAssertEqual(result.today.map(\.id), ["r-today-evening", "r-completed-past"])
        XCTAssertEqual(result.upcoming.map(\.id), ["r-upcoming"])
        XCTAssertEqual(result.noDue.map(\.id), ["r-nodue-high", "r-nodue-low"])
    }

    func testProposalSummaryExtraction() {
        let utc = TimeZone(secondsFromGMT: 0)!

        let eventProposal = CalendarProposal(
            id: "prop-1",
            kind: "create_event",
            payload: [
                "title": .string("Architecture Sync"),
                "start_at": .string("2026-11-30T15:00:00Z"),
                "end_at": .string("2026-11-30T16:00:00Z"),
                "all_day": .bool(false),
                "location": .string("Zoom"),
                "calendar_name": .string("Work"),
            ],
            reason: "Requested during sprint planning"
        )
        let evSummary = CalendarLogic.proposalSummary(eventProposal, timeZone: utc)
        XCTAssertEqual(evSummary.title, "Architecture Sync")
        XCTAssertTrue(evSummary.detail.contains("Nov 30"))
        XCTAssertTrue(evSummary.detail.contains("3:00 PM \u{2013} 4:00 PM"))
        XCTAssertTrue(evSummary.detail.contains("Zoom"))
        XCTAssertTrue(evSummary.detail.contains("Work"))
        XCTAssertTrue(evSummary.detail.contains("Requested during sprint planning"))

        let reminderProposal = CalendarProposal(
            id: "prop-2",
            kind: "create_reminder",
            payload: [
                "title": .string("Send Q4 metrics"),
                "list_name": .string("Work"),
                "due_at": .string("2026-12-01T17:00:00Z"),
            ],
            reason: "Follow-up from standup"
        )
        let remSummary = CalendarLogic.proposalSummary(reminderProposal, timeZone: utc)
        XCTAssertEqual(remSummary.title, "Send Q4 metrics")
        XCTAssertTrue(remSummary.detail.contains("Work"))
        XCTAssertTrue(remSummary.detail.contains("Due Dec 1, 5:00 PM"))
        XCTAssertTrue(remSummary.detail.contains("Follow-up from standup"))

        let deleteProposal = CalendarProposal(
            id: "prop-3",
            kind: "delete_event",
            payload: ["event_id": .string("ev-99")],
            reason: "Duplicate hold"
        )
        let delSummary = CalendarLogic.proposalSummary(deleteProposal, timeZone: utc)
        XCTAssertEqual(delSummary.title, "Delete Calendar Event")
        XCTAssertTrue(delSummary.detail.contains("Removes event from calendar"))
        XCTAssertTrue(delSummary.detail.contains("Duplicate hold"))
    }

    func testProposalDetailsAndBatchApprovalContracts() throws {
        let utc = TimeZone(secondsFromGMT: 0)!
        let proposal = CalendarProposal(
            id: "prop-rich-1",
            sessionId: "chat-123",
            kind: "create_event",
            payload: [
                "title": .string("Product Roadmap Review"),
                "start_at": .string("2026-12-06T14:00:00Z"),
                "end_at": .string("2026-12-06T15:30:00Z"),
                "all_day": .bool(false),
                "calendar_name": .string("Work"),
                "location": .string("Conf Room B"),
                "notes": .string("Bring Q1 priorities"),
            ],
            reason: "Requested in planning chat"
        )

        let details = CalendarLogic.proposalDetails(proposal, timeZone: utc)
        XCTAssertEqual(details.title, "Product Roadmap Review")
        XCTAssertEqual(details.kindLabel, "New Event")
        XCTAssertEqual(details.dateTimeText, "Sun, Dec 6 \u{00B7} 2:00 PM \u{2013} 3:30 PM")
        XCTAssertEqual(details.calendarName, "Work")
        XCTAssertEqual(details.location, "Conf Room B")
        XCTAssertEqual(details.notes, "Bring Q1 priorities")
        XCTAssertEqual(details.reason, "Requested in planning chat")
        XCTAssertFalse(details.isAllDay)

        let req = CalendarAPI.listProposals(status: "pending", limit: 50, sessionId: "chat-123")
        XCTAssertEqual(req.path, "/api/v1/calendar/proposals")
        XCTAssertTrue(req.query.contains(URLQueryItem(name: "session_id", value: "chat-123")))

        let batchReq = CalendarAPI.approveProposalsBatch(ids: ["p1", "p2"])
        XCTAssertEqual(batchReq.method, "POST")
        XCTAssertEqual(batchReq.path, "/api/v1/calendar/proposals/approve-batch")

        let batchJSON = """
        {
          "approved": [
            {
              "proposal": {
                "id": "p1",
                "kind": "create_event",
                "status": "approved",
                "payload": {"title": "Sync"},
                "reason": "Team sync"
              }
            }
          ],
          "failed": [
            {"id": "p2", "error": "proposal is already approved"}
          ]
        }
        """
        let decoded = try JSONDecoder().decode(
            CalendarBatchApproveProposalsResponse.self,
            from: Data(batchJSON.utf8)
        )
        XCTAssertEqual(decoded.approved.count, 1)
        XCTAssertEqual(decoded.approved.first?.proposal.id, "p1")
        XCTAssertEqual(decoded.failed.count, 1)
        XCTAssertEqual(decoded.failed.first?.id, "p2")
    }

    // MARK: - Codable Decoding & Round-Trip Tests

    func testCalendarModelsDecodingAndRoundTrip() throws {
        let briefingJSON = """
        {
          "date": "2026-11-29",
          "events": [
            {
              "id": "ev-1",
              "workspace_id": "ws-1",
              "user_id": "u-1",
              "source_id": "src-1",
              "external_id": "ek-123",
              "calendar_name": "Work",
              "calendar_color": "#3B82F6",
              "title": "Deep Work Block",
              "notes": "No Slack",
              "location": "Home Office",
              "url": "https://example.com/meet",
              "start_at": "2026-11-29T10:00:00Z",
              "end_at": "2026-11-29T12:00:00Z",
              "all_day": false,
              "timezone": "America/Los_Angeles",
              "status": "confirmed",
              "attendees": [
                {"email": "alex@example.com", "name": "Alex", "status": "accepted"}
              ],
              "recurrence_rule": "FREQ=WEEKLY;BYDAY=MO",
              "created_at": "2026-11-28T00:00:00Z",
              "updated_at": "2026-11-28T00:00:00Z"
            }
          ],
          "overdue_reminders": [
            {
              "id": "rem-1",
              "workspace_id": "ws-1",
              "user_id": "u-1",
              "list_name": "Personal",
              "title": "Pay invoice",
              "due_at": "2026-11-28T17:00:00Z",
              "priority": 1,
              "completed": false,
              "created_at": "2026-11-20T00:00:00Z",
              "updated_at": "2026-11-20T00:00:00Z"
            }
          ],
          "due_today_reminders": [],
          "pending_proposals_count": 2,
          "focus": {
            "workspace_id": "ws-1",
            "user_id": "u-1",
            "mode": "Deep Work",
            "active": true,
            "suppress_notifications": true,
            "updated_at": "2026-11-29T09:00:00Z"
          }
        }
        """.data(using: .utf8)!

        let briefing = try JSONDecoder().decode(CalendarDailyBriefing.self, from: briefingJSON)
        XCTAssertEqual(briefing.date, "2026-11-29")
        XCTAssertEqual(briefing.events.count, 1)
        XCTAssertEqual(briefing.events[0].calendarName, "Work")
        XCTAssertEqual(briefing.events[0].attendees.first?.email, "alex@example.com")
        XCTAssertEqual(briefing.overdueReminders.count, 1)
        XCTAssertEqual(briefing.overdueReminders[0].priority, 1)
        XCTAssertEqual(briefing.pendingProposalsCount, 2)
        XCTAssertEqual(briefing.focus.mode, "Deep Work")
        XCTAssertTrue(briefing.focus.active)
        XCTAssertTrue(briefing.focus.suppressNotifications)

        let roundTripped = try JSONDecoder().decode(
            CalendarDailyBriefing.self,
            from: JSONEncoder().encode(briefing)
        )
        XCTAssertEqual(roundTripped, briefing)
    }

    func testEventKitSyncPayloadAndResponseDecoding() throws {
        let req = EventKitSyncRequest(
            sourceName: "Apple Calendar & Reminders",
            windowStart: "2026-11-22T00:00:00Z",
            windowEnd: "2026-12-29T00:00:00Z",
            events: [
                EventKitSyncEventPayload(
                    externalId: "ek-ev-1",
                    calendarName: "Home",
                    calendarColor: "#10B981",
                    title: "Dinner",
                    startAt: "2026-11-29T19:00:00Z",
                    endAt: "2026-11-29T20:30:00Z",
                    allDay: false
                )
            ],
            reminders: [
                EventKitSyncReminderPayload(
                    externalId: "ek-rem-1",
                    listName: "Groceries",
                    title: "Coffee beans",
                    priority: 5,
                    completed: false
                )
            ],
            pruneMissingReminders: true
        )
        let encoded = try JSONEncoder().encode(req)
        let decodedReq = try JSONDecoder().decode(EventKitSyncRequest.self, from: encoded)
        XCTAssertEqual(decodedReq, req)

        let respJSON = """
        {
          "source_id": "src-ek-1",
          "events_upserted": 12,
          "events_deleted": 1,
          "reminders_upserted": 8,
          "reminders_deleted": 0,
          "writebacks": [
            {
              "id": "wb-1",
              "item_kind": "event",
              "op": "create",
              "queued_at": "2026-11-29T21:59:58.123456Z",
              "event": {"id": "ev-1", "title": "Focus Block", "start_at": "2026-11-30T10:00:00Z", "end_at": "2026-11-30T11:00:00Z", "calendar_name": "Work"}
            },
            {
              "id": "wb-2",
              "item_kind": "reminder",
              "op": "delete",
              "external_id": "ek-rem-9",
              "queued_at": "2026-11-29T21:59:59Z"
            }
          ],
          "writebacks_failed": 1,
          "synced_at": "2026-11-29T22:00:00Z"
        }
        """.data(using: .utf8)!

        let resp = try JSONDecoder().decode(EventKitSyncResponse.self, from: respJSON)
        XCTAssertEqual(resp.sourceId, "src-ek-1")
        XCTAssertEqual(resp.eventsUpserted, 12)
        XCTAssertEqual(resp.eventsDeleted, 1)
        XCTAssertEqual(resp.remindersUpserted, 8)
        XCTAssertEqual(resp.writebacks.count, 2)
        XCTAssertEqual(resp.writebacks[0].event?.title, "Focus Block")
        XCTAssertEqual(resp.writebacks[0].externalId, "")
        XCTAssertNil(resp.writebacks[1].event)
        XCTAssertEqual(resp.writebacks[1].externalId, "ek-rem-9")
        XCTAssertEqual(resp.writebacksFailed, 1)

        // The acknowledgement echoes queued_at untouched so the server can tell whether
        // Vesper changed the item again while Apple applied it.
        let ack = CalendarWritebackAckBody(results: [
            .applied(resp.writebacks[0], externalId: "ek-new", calendarName: "Work"),
            .failed(resp.writebacks[1], "read-only list"),
        ])
        let ackJSON = try XCTUnwrap(JSONSerialization.jsonObject(with: JSONEncoder().encode(ack)) as? [String: Any])
        let results = try XCTUnwrap(ackJSON["results"] as? [[String: Any]])
        XCTAssertEqual(results[0]["queued_at"] as? String, "2026-11-29T21:59:58.123456Z")
        XCTAssertEqual(results[0]["external_id"] as? String, "ek-new")
        XCTAssertEqual(results[0]["ok"] as? Bool, true)
        XCTAssertEqual(results[1]["ok"] as? Bool, false)
        XCTAssertEqual(results[1]["error"] as? String, "read-only list")
    }

    func testSplitOccurrenceExternalId() {
        let split = CalendarLogic.splitOccurrenceExternalId("ABC-123:XYZ@1764500400")
        XCTAssertEqual(split.baseId, "ABC-123:XYZ")
        XCTAssertEqual(split.occurrenceStart, Date(timeIntervalSince1970: 1_764_500_400))

        XCTAssertEqual(CalendarLogic.splitOccurrenceExternalId("plain-id").baseId, "plain-id")
        XCTAssertNil(CalendarLogic.splitOccurrenceExternalId("plain-id").occurrenceStart)
        // An "@" that isn't followed by seconds belongs to the identifier.
        XCTAssertNil(CalendarLogic.splitOccurrenceExternalId("user@example.com").occurrenceStart)
        XCTAssertEqual(CalendarLogic.splitOccurrenceExternalId("user@example.com").baseId, "user@example.com")
        XCTAssertNil(CalendarLogic.splitOccurrenceExternalId("@123").occurrenceStart)
    }

    func testApproveProposalAndFreeSlotDecoding() throws {
        let approveJSON = """
        {
          "proposal": {
            "id": "prop-1",
            "kind": "create_event",
            "payload": {"title": "Sync"},
            "status": "approved"
          },
          "event": {
            "id": "ev-created-1",
            "title": "Sync",
            "start_at": "2026-11-30T14:00:00Z",
            "end_at": "2026-11-30T14:30:00Z"
          }
        }
        """.data(using: .utf8)!
        let approve = try JSONDecoder().decode(CalendarApproveProposalResponse.self, from: approveJSON)
        XCTAssertEqual(approve.proposal.status, "approved")
        XCTAssertEqual(approve.event?.id, "ev-created-1")
        XCTAssertNil(approve.reminder)

        let slotsJSON = """
        {
          "slots": [
            {"start_at": "2026-11-30T09:00:00Z", "end_at": "2026-11-30T10:00:00Z", "duration_mins": 60}
          ]
        }
        """.data(using: .utf8)!
        let slots = try JSONDecoder().decode(CalendarFreeSlotListResponse.self, from: slotsJSON)
        XCTAssertEqual(slots.slots.count, 1)
        XCTAssertEqual(slots.slots[0].durationMins, 60)
    }

    // MARK: - API Request Construction Tests

    func testCalendarAPIRequestURLsAndMethods() {
        let briefing = CalendarAPI.dailyBriefing(date: "2026-11-29", tz: "America/Los_Angeles")
        XCTAssertEqual(briefing.method, "GET")
        XCTAssertEqual(briefing.pathAndQuery, "/api/v1/calendar/briefing?date=2026-11-29&tz=America%2FLos_Angeles")

        let sources = CalendarAPI.listSources()
        XCTAssertEqual(sources.method, "GET")
        XCTAssertEqual(sources.pathAndQuery, "/api/v1/calendar/sources")

        let upsert = CalendarAPI.upsertSource(kind: "caldav", name: "iCloud", caldavUrl: "https://caldav.icloud.com")
        XCTAssertEqual(upsert.method, "POST")
        XCTAssertEqual(upsert.pathAndQuery, "/api/v1/calendar/sources")
        XCTAssertNotNil(upsert.body)

        let delSource = CalendarAPI.deleteSource(id: "src-1")
        XCTAssertEqual(delSource.method, "DELETE")
        XCTAssertEqual(delSource.pathAndQuery, "/api/v1/calendar/sources/src-1")

        let syncCalDAV = CalendarAPI.syncCalDAVSource(id: "src-1")
        XCTAssertEqual(syncCalDAV.method, "POST")
        XCTAssertEqual(syncCalDAV.pathAndQuery, "/api/v1/calendar/sources/src-1/sync")

        let syncEK = CalendarAPI.syncEventKit(EventKitSyncRequest())
        XCTAssertEqual(syncEK.method, "POST")
        XCTAssertEqual(syncEK.pathAndQuery, "/api/v1/calendar/sync/eventkit")

        let listEvents = CalendarAPI.listEvents(
            start: "2026-11-29T00:00:00Z",
            end: "2026-12-06T00:00:00Z",
            calendarName: "Work",
            query: "sync"
        )
        XCTAssertEqual(listEvents.method, "GET")
        XCTAssertEqual(
            listEvents.pathAndQuery,
            "/api/v1/calendar/events?start=2026-11-29T00%3A00%3A00Z&end=2026-12-06T00%3A00%3A00Z&calendar_name=Work&q=sync"
        )

        let createEv = CalendarAPI.createEvent(
            title: "Standup",
            startAt: "2026-11-29T09:00:00Z",
            endAt: "2026-11-29T09:15:00Z"
        )
        XCTAssertEqual(createEv.method, "POST")
        XCTAssertEqual(createEv.pathAndQuery, "/api/v1/calendar/events")

        let updateEv = CalendarAPI.updateEvent(
            id: "ev-1",
            title: "Standup (Updated)",
            clearCoords: true
        )
        XCTAssertEqual(updateEv.method, "PATCH")
        XCTAssertEqual(updateEv.pathAndQuery, "/api/v1/calendar/events/ev-1")
        XCTAssertNotNil(updateEv.body)

        let delEv = CalendarAPI.deleteEvent(id: "ev-1")
        XCTAssertEqual(delEv.method, "DELETE")
        XCTAssertEqual(delEv.pathAndQuery, "/api/v1/calendar/events/ev-1")

        let freeSlots = CalendarAPI.findFreeSlots(
            start: "2026-11-29T00:00:00Z",
            end: "2026-12-01T00:00:00Z",
            durationMins: 45,
            timezone: "UTC"
        )
        XCTAssertEqual(freeSlots.method, "GET")
        XCTAssertEqual(
            freeSlots.pathAndQuery,
            "/api/v1/calendar/free-slots?start=2026-11-29T00%3A00%3A00Z&end=2026-12-01T00%3A00%3A00Z&duration_mins=45&timezone=UTC"
        )

        let listRem = CalendarAPI.listReminders(completed: false, listName: "Work", query: "tax")
        XCTAssertEqual(listRem.method, "GET")
        XCTAssertEqual(listRem.pathAndQuery, "/api/v1/calendar/reminders?completed=false&list_name=Work&q=tax")

        let createRem = CalendarAPI.createReminder(title: "Submit report")
        XCTAssertEqual(createRem.method, "POST")
        XCTAssertEqual(createRem.pathAndQuery, "/api/v1/calendar/reminders")

        let updateRem = CalendarAPI.updateReminder(id: "rem-1", completed: true)
        XCTAssertEqual(updateRem.method, "PATCH")
        XCTAssertEqual(updateRem.pathAndQuery, "/api/v1/calendar/reminders/rem-1")

        let delRem = CalendarAPI.deleteReminder(id: "rem-1")
        XCTAssertEqual(delRem.method, "DELETE")
        XCTAssertEqual(delRem.pathAndQuery, "/api/v1/calendar/reminders/rem-1")

        let listProps = CalendarAPI.listProposals(status: "pending")
        XCTAssertEqual(listProps.method, "GET")
        XCTAssertEqual(listProps.pathAndQuery, "/api/v1/calendar/proposals?status=pending")

        let approveProp = CalendarAPI.approveProposal(id: "prop-1")
        XCTAssertEqual(approveProp.method, "POST")
        XCTAssertEqual(approveProp.pathAndQuery, "/api/v1/calendar/proposals/prop-1/approve")

        let rejectProp = CalendarAPI.rejectProposal(id: "prop-1")
        XCTAssertEqual(rejectProp.method, "POST")
        XCTAssertEqual(rejectProp.pathAndQuery, "/api/v1/calendar/proposals/prop-1/reject")

        let getFocus = CalendarAPI.getFocusState()
        XCTAssertEqual(getFocus.method, "GET")
        XCTAssertEqual(getFocus.pathAndQuery, "/api/v1/calendar/focus")

        let setFocus = CalendarAPI.setFocusState(mode: "Deep Work", active: true, suppressNotifications: true)
        XCTAssertEqual(setFocus.method, "PUT")
        XCTAssertEqual(setFocus.pathAndQuery, "/api/v1/calendar/focus")
    }

    // MARK: - Event Edit Draft Tests

    func testCalendarEventDraftPreservesFieldsAndClearsCoordsWhenLocationRemoved() throws {
        let original = CalendarEvent(
            id: "ev-42",
            calendarName: "Work",
            calendarColor: "#10B981",
            title: "Coffee with Alex",
            notes: "Bring laptop",
            location: "537 SW 12th Ave, Portland, OR",
            locationTitle: "Heart Coffee Roasters",
            locationLat: 45.5219,
            locationLng: -122.6836,
            url: "https://example.com/meet",
            startAt: "2026-12-05T17:00:00Z",
            endAt: "2026-12-05T18:00:00Z",
            allDay: false,
            timezone: "America/Los_Angeles"
        )

        var draft = CalendarEventDraft(event: original)
        XCTAssertEqual(draft.title, "Coffee with Alex")
        XCTAssertEqual(draft.calendarName, "Work")
        XCTAssertEqual(draft.calendarColor, "#10B981")
        XCTAssertEqual(draft.locationTitle, "Heart Coffee Roasters")
        XCTAssertEqual(draft.locationLat, 45.5219)
        XCTAssertEqual(draft.locationLng, -122.6836)
        XCTAssertEqual(draft.url, "https://example.com/meet")
        XCTAssertEqual(draft.notes, "Bring laptop")
        XCTAssertTrue(draft.canSave)

        // Keeping coordinates does not set clearCoords.
        let keepBody = draft.makeUpdateBody(against: original)
        XCTAssertNil(keepBody.clearCoords)
        XCTAssertEqual(keepBody.locationLat, 45.5219)
        XCTAssertEqual(keepBody.locationLng, -122.6836)

        // Clearing location, notes, url, and coordinates sends explicit empty strings + clearCoords = true.
        draft.title = "  Virtual Sync  "
        draft.location = ""
        draft.locationTitle = ""
        draft.locationLat = nil
        draft.locationLng = nil
        draft.notes = ""
        draft.url = ""

        let clearBody = draft.makeUpdateBody(against: original)
        XCTAssertEqual(clearBody.title, "Virtual Sync")
        XCTAssertEqual(clearBody.location, "")
        XCTAssertEqual(clearBody.locationTitle, "")
        XCTAssertEqual(clearBody.notes, "")
        XCTAssertEqual(clearBody.url, "")
        XCTAssertEqual(clearBody.clearCoords, true)
        XCTAssertNil(clearBody.locationLat)
        XCTAssertNil(clearBody.locationLng)

        // Moving start past end preserves original duration (1 hour).
        let oldStart = draft.startDate
        let newStart = oldStart.addingTimeInterval(7200)
        let shiftedEnd = CalendarEventDraft.adjustedEndDate(
            oldStart: oldStart,
            newStart: newStart,
            currentEnd: draft.endDate,
            allDay: false
        )
        XCTAssertEqual(shiftedEnd.timeIntervalSince(newStart), 3600, accuracy: 0.5)
    }

    // MARK: - Maps Dock Context & Persona Map Overlay Extraction Tests

    func testMapsContextBodyAndStripContext() {
        let anchor = MapAnchorLogic.ResolvedAnchor(
            source: .home,
            label: "Home",
            subtitle: "1100 NW Glisan St",
            coordinate: .init(lat: 45.5267, lng: -122.6821)
        )
        let events = [
            CalendarEvent(
                id: "ev-1",
                title: "Coffee with Alex",
                location: "537 SW 12th Ave",
                locationTitle: "Heart Coffee Roasters",
                locationLat: 45.5219,
                locationLng: -122.6836,
                startAt: "2026-12-05T17:00:00Z",
                endAt: "2026-12-05T18:00:00Z"
            ),
        ]
        let saved = [
            SavedPlace(id: "pl-1", label: "Home", kind: "home", address: "1100 NW Glisan St", lat: 45.5267, lng: -122.6821),
        ]

        let body = WorkCompanionLogic.mapsContextBody(
            "What's the route for all my events today?",
            dayKey: "2026-12-05",
            isToday: true,
            transportMode: "Driving",
            anchor: anchor,
            events: events,
            savedPlaces: saved,
            timeZone: TimeZone(secondsFromGMT: 0)!
        )
        XCTAssertTrue(body.contains("<!-- vesper:maps-context -->"))
        XCTAssertTrue(body.contains("Coffee with Alex"))
        XCTAssertTrue(body.contains("Heart Coffee Roasters"))
        XCTAssertTrue(body.contains("45.52190, -122.68360"))

        let stripped = ChatTranscriptLogic.stripContext(body)
        XCTAssertEqual(stripped.typedBody, "What's the route for all my events today?")
        XCTAssertFalse(stripped.mapsContextLines.isEmpty)
    }

    func testMapCanvasOverlaySpecExtractsCoordsAndQueryWaypoints() {
        let markdown = """
        Here is your route for today's events:

        ```map
        {
          "title": "Today's Events Route",
          "transport": "driving",
          "pins": [
            {"label": "Home", "lat": 45.5267, "lon": -122.6821},
            {"label": "Heart Coffee", "query": "Heart Coffee Roasters, Portland OR", "detail": "10:00 AM"}
          ],
          "routes": [
            {
              "label": "Today's Stops",
              "points": [
                {"label": "Home", "lat": 45.5267, "lon": -122.6821},
                {"label": "Heart Coffee", "query": "Heart Coffee Roasters, Portland OR"},
                "Guardian Games, Portland OR"
              ]
            }
          ]
        }
        ```
        """

        let spec = MapCanvasOverlaySpec.extractLatest(from: markdown)
        XCTAssertNotNil(spec)
        XCTAssertEqual(spec?.title, "Today's Events Route")
        XCTAssertEqual(spec?.transport, "driving")
        XCTAssertEqual(spec?.pins.count, 2)
        XCTAssertEqual(spec?.pins[0].lat, 45.5267)
        XCTAssertNil(spec?.pins[1].lat)
        XCTAssertEqual(spec?.pins[1].query, "Heart Coffee Roasters, Portland OR")
        XCTAssertEqual(spec?.routes.count, 1)
        XCTAssertEqual(spec?.routes[0].waypoints.count, 3)
        XCTAssertEqual(spec?.routes[0].waypoints[2].query, "Guardian Games, Portland OR")
    }

    func testSuppressInlineMapsOmitsCoordinateAndQueryMapBlocksWhilePreservingProse() {
        let coordMarkdown = """
        Here is your drive to Seattle:

        ```map
        {
          "title": "Portland to Seattle",
          "pins": [
            {"label": "Portland", "lat": 45.5231, "lon": -122.6765},
            {"label": "Seattle", "lat": 47.6062, "lon": -122.3321}
          ],
          "routes": [
            {"label": "I-5 North", "points": [[45.5231, -122.6765], [47.6062, -122.3321]]}
          ]
        }
        ```

        Plan on about 3 hours depending on traffic.
        """

        // Regular Chat still renders the inline map card.
        let regular = ChatTranscriptLogic.parseMessage(coordMarkdown)
        XCTAssertEqual(regular.suppressedMapCount, 0)
        XCTAssertTrue(regular.segments.contains { if case .map = $0 { return true }; return false })

        // Map & Places suppresses the inline map card while keeping prose and main-map spec intact.
        let suppressed = ChatTranscriptLogic.parseMessage(coordMarkdown, suppressInlineMaps: true)
        XCTAssertEqual(suppressed.suppressedMapCount, 1)
        XCTAssertFalse(suppressed.segments.contains { if case .map = $0 { return true }; return false })
        XCTAssertFalse(suppressed.segments.contains { if case .invalidBlock = $0 { return true }; return false })
        XCTAssertEqual(suppressed.segments.count, 2)
        if case .markdown(let first) = suppressed.segments[0],
           case .markdown(let second) = suppressed.segments[1] {
            XCTAssertEqual(first.trimmingCharacters(in: .whitespacesAndNewlines), "Here is your drive to Seattle:")
            XCTAssertEqual(second.trimmingCharacters(in: .whitespacesAndNewlines), "Plan on about 3 hours depending on traffic.")
        } else {
            XCTFail("Expected only markdown prose segments when inline maps are suppressed")
        }
        XCTAssertNotNil(MapCanvasOverlaySpec.extractLatest(from: coordMarkdown))

        // Query/address-only map blocks (geocoded by MapKit on the main canvas) are also suppressed
        // instead of surfacing an invalid-block error card in the docked chat.
        let queryOnlyMarkdown = """
        Plotted your coffee stop on the map.

        ```map
        {
          "title": "Coffee Route",
          "routes": [
            {"label": "Walk", "points": ["Home", "Heart Coffee Roasters, Portland OR"]}
          ]
        }
        ```
        """
        let suppressedQuery = ChatTranscriptLogic.parseMessage(queryOnlyMarkdown, suppressInlineMaps: true)
        XCTAssertEqual(suppressedQuery.suppressedMapCount, 1)
        XCTAssertEqual(suppressedQuery.segments.count, 1)
        if case .markdown(let prose) = suppressedQuery.segments.first {
            XCTAssertEqual(prose.trimmingCharacters(in: .whitespacesAndNewlines), "Plotted your coffee stop on the map.")
        } else {
            XCTFail("Expected only markdown prose for query-only map block")
        }
        XCTAssertNotNil(MapCanvasOverlaySpec.extractLatest(from: queryOnlyMarkdown))

        // Truly malformed JSON still surfaces an invalid-block error rather than failing silently.
        let malformedMarkdown = "Tried to route it:\n\n```map\n{not valid json\n```"
        let malformed = ChatTranscriptLogic.parseMessage(malformedMarkdown, suppressInlineMaps: true)
        XCTAssertEqual(malformed.suppressedMapCount, 0)
        XCTAssertTrue(malformed.segments.contains {
            if case .invalidBlock(let kind, _, _) = $0 { return kind == "map" }
            return false
        })
    }

    func testParsedMessageCacheSeparatesSuppressedInlineMaps() {
        let cache = ChatParsedMessageCache(maxEntries: 8)
        let md = "Route:\n\n```map\n{\"pins\":[{\"label\":\"PDX\",\"lat\":45.52,\"lon\":-122.68}]}\n```"

        let regular = cache.parsed(messageId: "m1", bodyMd: md, extractSources: true, knownPersonaNames: [], suppressInlineMaps: false)
        let mapsHost = cache.parsed(messageId: "m1", bodyMd: md, extractSources: true, knownPersonaNames: [], suppressInlineMaps: true)

        XCTAssertEqual(cache.count, 2)
        XCTAssertTrue(regular.segments.contains { if case .map = $0 { return true }; return false })
        XCTAssertEqual(regular.suppressedMapCount, 0)
        XCTAssertEqual(mapsHost.segments.count, 1)
        if case .markdown(let prose) = mapsHost.segments.first {
            XCTAssertEqual(prose.trimmingCharacters(in: .whitespacesAndNewlines), "Route:")
        } else {
            XCTFail("Expected only markdown prose in cached mapsHost parse")
        }
        XCTAssertEqual(mapsHost.suppressedMapCount, 1)
    }

    func testStreamingDisplayAndReplyFoldingRespectSuppressInlineMaps() {
        let openMap = "Drawing your route:\n\n```map\n{\"title\":\"Today's Route\",\"pins\":[{\"label\":\"Home\""
        let streamingMap = ChatStreamingMarkdownLogic.prepareForDisplay(openMap)
        XCTAssertEqual(streamingMap.visiblePendingRichBlock(suppressInlineMaps: false)?.kind, "map")
        XCTAssertNil(streamingMap.visiblePendingRichBlock(suppressInlineMaps: true))

        // Non-map rich blocks (like charts) still show their streaming placeholder.
        let openChart = "Metrics:\n\n```chart\n{\"type\":\"bar\",\"title\":\"Miles\""
        let streamingChart = ChatStreamingMarkdownLogic.prepareForDisplay(openChart)
        XCTAssertEqual(streamingChart.visiblePendingRichBlock(suppressInlineMaps: true)?.kind, "chart")

        // A long map JSON block shouldn't trigger reply folding when suppressed.
        let manyPins = (0..<50).map { i in
            "    {\"label\": \"Stop \(i)\", \"lat\": 45.52, \"lon\": -122.68}"
        }.joined(separator: ",\n")
        let longMapReply = "Updated the map with all 50 stops.\n\n```map\n{\n  \"pins\": [\n\(manyPins)\n  ]\n}\n```"
        XCTAssertTrue(ChatReplyFoldingLogic.isFoldableReply(longMapReply))
        let foldingBody = ChatTranscriptLogic.bodyForReplyFolding(longMapReply, suppressInlineMaps: true)
        XCTAssertEqual(foldingBody, "Updated the map with all 50 stops.")
        XCTAssertFalse(ChatReplyFoldingLogic.isFoldableReply(foldingBody))
    }

    // MARK: - Saved Place Matching & Calendar Event QOL Tests

    func testSavedPlaceMatcherQuickPickAndSearchRanking() {
        let places = [
            SavedPlace(id: "fav-2", label: "Guardian Games", kind: "saved", locationTitle: "Guardian Games", address: "345 SE Taylor St, Portland, OR", lat: 45.5150, lng: -122.6623),
            SavedPlace(id: "stay-1", label: "Hotel Monaco", kind: "stay", locationTitle: "Kimpton Hotel Monaco", address: "1101 4th Ave, Seattle, WA", lat: 47.6069, lng: -122.3336),
            SavedPlace(id: "work-1", label: "HQ", kind: "work", locationTitle: "Downtown Office", address: "100 SW Main St, Portland, OR", lat: 45.5160, lng: -122.6750),
            SavedPlace(id: "home-1", label: "Home", kind: "home", locationTitle: "Pearl District", address: "1100 NW Glisan St, Portland, OR", lat: 45.5267, lng: -122.6821),
            SavedPlace(id: "fav-1", label: "Coffee Shop", kind: "saved", locationTitle: "Heart Coffee Roasters", address: "537 SW 12th Ave, Portland, OR", lat: 45.5219, lng: -122.6836),
        ]

        // Quick-pick ordering prioritizes Home -> Work -> Stay -> Favorites (alphabetical).
        let quick = SavedPlaceMatcher.sortedForQuickPick(places)
        XCTAssertEqual(quick.map(\.id), ["home-1", "work-1", "stay-1", "fav-1", "fav-2"])

        // Exact matches recognize Home/Work aliases, custom labels, locationTitle, and addresses.
        XCTAssertEqual(SavedPlaceMatcher.exactMatch(for: "home", in: places)?.id, "home-1")
        XCTAssertEqual(SavedPlaceMatcher.exactMatch(for: "My Home", in: places)?.id, "home-1")
        XCTAssertEqual(SavedPlaceMatcher.exactMatch(for: "work", in: places)?.id, "work-1")
        XCTAssertEqual(SavedPlaceMatcher.exactMatch(for: "office", in: places)?.id, "work-1")
        XCTAssertEqual(SavedPlaceMatcher.exactMatch(for: "guardian games", in: places)?.id, "fav-2")
        XCTAssertEqual(SavedPlaceMatcher.exactMatch(for: "Heart Coffee Roasters", in: places)?.id, "fav-1")
        XCTAssertNil(SavedPlaceMatcher.exactMatch(for: "Unknown Spot", in: places))

        // Partial/prefix matching surfaces saved places cleanly while typing.
        XCTAssertEqual(SavedPlaceMatcher.matching(query: "ho", in: places).first?.id, "home-1")
        XCTAssertEqual(SavedPlaceMatcher.matching(query: "heart", in: places).map(\.id), ["fav-1"])
        XCTAssertEqual(SavedPlaceMatcher.matching(query: "glisan", in: places).map(\.id), ["home-1"])
        XCTAssertEqual(SavedPlaceMatcher.matching(query: "hotel", in: places).map(\.id), ["stay-1"])
        XCTAssertEqual(SavedPlaceMatcher.kindLabel("stay"), "Trip Stay")
        XCTAssertEqual(SavedPlaceMatcher.kindSymbol("home"), "house.fill")
    }

    func testCalendarEventDraftDefaultTimesAndAllDayToggle() {
        let cal = Self.utcCalendar
        let now = APIDate.parse("2026-12-05T16:12:45Z")!

        // Today rounds up to the next clean 30-minute mark (:30) with 1h duration.
        let todayRange = CalendarEventDraft.defaultTimeRange(forAnchor: now, now: now, calendar: cal)
        XCTAssertEqual(CalendarLogic.isoString(from: todayRange.start), "2026-12-05T16:30:00Z")
        XCTAssertEqual(CalendarLogic.isoString(from: todayRange.end), "2026-12-05T17:30:00Z")

        // Past :30 rounds up to the next hour (:00).
        let lateHour = APIDate.parse("2026-12-05T16:43:10Z")!
        let nextHourRange = CalendarEventDraft.defaultTimeRange(forAnchor: lateHour, now: lateHour, calendar: cal)
        XCTAssertEqual(CalendarLogic.isoString(from: nextHourRange.start), "2026-12-05T17:00:00Z")
        XCTAssertEqual(CalendarLogic.isoString(from: nextHourRange.end), "2026-12-05T18:00:00Z")

        // A different day defaults to 9:00 AM - 10:00 AM on that day.
        let nextWeek = CalendarLogic.date(fromDayKey: "2026-12-12", calendar: cal)!
        let futureRange = CalendarEventDraft.defaultTimeRange(forAnchor: nextWeek, now: now, calendar: cal)
        XCTAssertEqual(CalendarLogic.isoString(from: futureRange.start), "2026-12-12T09:00:00Z")
        XCTAssertEqual(CalendarLogic.isoString(from: futureRange.end), "2026-12-12T10:00:00Z")

        // Toggling all-day ON normalizes to midnight..next midnight; toggling OFF snaps back to 9..10 AM.
        let allDayOn = CalendarEventDraft.normalizedDatesForAllDayToggle(
            allDay: true,
            startDate: todayRange.start,
            endDate: todayRange.end,
            calendar: cal
        )
        XCTAssertEqual(CalendarLogic.isoString(from: allDayOn.start), "2026-12-05T00:00:00Z")
        XCTAssertEqual(CalendarLogic.isoString(from: allDayOn.end), "2026-12-06T00:00:00Z")

        let allDayOff = CalendarEventDraft.normalizedDatesForAllDayToggle(
            allDay: false,
            startDate: allDayOn.start,
            endDate: allDayOn.end,
            calendar: cal
        )
        XCTAssertEqual(CalendarLogic.isoString(from: allDayOff.start), "2026-12-05T09:00:00Z")
        XCTAssertEqual(CalendarLogic.isoString(from: allDayOff.end), "2026-12-05T10:00:00Z")
    }

    func testKnownCalendarsDeduplicatesAndSorts() {
        let events = [
            CalendarEvent(id: "1", calendarName: "Work", calendarColor: "#10B981", title: "Standup"),
            CalendarEvent(id: "2", calendarName: "work", calendarColor: "#EF4444", title: "Review"),
            CalendarEvent(id: "3", calendarName: "Personal", calendarColor: "#3B82F6", title: "Gym"),
        ]
        let sources = [
            CalendarSource(id: "s1", kind: "caldav", name: "Family", color: "#F59E0B"),
            CalendarSource(id: "s2", kind: "eventkit", name: "Apple Calendar & Reminders", color: "#6366F1"),
        ]
        let known = CalendarLogic.knownCalendars(from: events, sources: sources)
        XCTAssertEqual(known.map(\.name), ["Family", "Personal", "Work"])
        XCTAssertEqual(known.first(where: { $0.name == "Work" })?.color, "#10B981")
    }
}
