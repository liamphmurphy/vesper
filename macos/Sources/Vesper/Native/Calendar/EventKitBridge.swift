import Foundation
import Observation
import VesperCore
#if canImport(EventKit)
import CoreGraphics
import EventKit
#endif

/// Authorization state for Apple Calendar or Apple Reminders.
enum EventKitAuthStatus: String, Sendable, Equatable {
    case notDetermined
    case restricted
    case denied
    case fullAccess
    case writeOnly
    case unsupported

    var isAuthorized: Bool {
        self == .fullAccess
    }

    var label: String {
        switch self {
        case .notDetermined: return "Not requested"
        case .restricted: return "Restricted"
        case .denied: return "Denied"
        case .fullAccess: return "Connected"
        case .writeOnly: return "Write-only"
        case .unsupported: return "Unavailable"
        }
    }
}

/// Summary counts from the most recent EventKit sync pass.
struct EventKitSyncCounts: Sendable, Equatable {
    var eventsUpserted: Int = 0
    var eventsDeleted: Int = 0
    var remindersUpserted: Int = 0
    var remindersDeleted: Int = 0
    var writtenBack: Int = 0
}

/// Bridges Apple's native EventKit (`EKEventStore`) with the Vesper Calendar API:
/// requests permissions, pushes local Calendar events & Reminders into Vesper,
/// writes back approved persona proposals into Apple Calendar / Reminders, and
/// auto-debounces syncs when `.EKEventStoreChanged` fires.
@MainActor
@Observable
final class EventKitBridge {
    private(set) var calendarAuth: EventKitAuthStatus = .notDetermined
    private(set) var remindersAuth: EventKitAuthStatus = .notDetermined
    private(set) var isSyncing: Bool = false
    private(set) var lastSyncedAt: Date? = nil
    private(set) var lastError: String? = nil
    private(set) var lastSyncedCounts = EventKitSyncCounts()

    @ObservationIgnored private var writtenProposalIds: Set<String> = []
    @ObservationIgnored private var lastApprovedCursor: Date? = nil
    @ObservationIgnored private var autoSyncClient: APIClient? = nil
    @ObservationIgnored private var onSyncCompleted: (@MainActor (EventKitSyncResponse) -> Void)? = nil
    @ObservationIgnored private var debounceTask: Task<Void, Never>? = nil
    @ObservationIgnored private var suppressStoreChangedUntil: Date = .distantPast
    @ObservationIgnored nonisolated(unsafe) private var storeChangedObserver: (any NSObjectProtocol)? = nil

    #if canImport(EventKit)
    @ObservationIgnored private let eventStore = EKEventStore()
    #endif

    init() {
        refreshAuthorizationStatus()
    }

    deinit {
        if let observer = storeChangedObserver {
            NotificationCenter.default.removeObserver(observer)
        }
    }

    /// Reads the current macOS TCC authorization status for Events and Reminders.
    func refreshAuthorizationStatus() {
        #if canImport(EventKit)
        calendarAuth = Self.mapAuthStatus(EKEventStore.authorizationStatus(for: .event))
        remindersAuth = Self.mapAuthStatus(EKEventStore.authorizationStatus(for: .reminder))
        #else
        calendarAuth = .unsupported
        remindersAuth = .unsupported
        #endif
    }

    /// Requests full access to both Apple Calendar events and Apple Reminders.
    /// Returns true if at least one store was granted full access.
    @discardableResult
    func requestAccess() async -> Bool {
        #if canImport(EventKit)
        lastError = nil
        var calendarGranted = calendarAuth.isAuthorized
        var remindersGranted = remindersAuth.isAuthorized

        if !calendarGranted {
            do {
                calendarGranted = try await eventStore.requestFullAccessToEvents()
            } catch {
                lastError = "Calendar access failed: \(error.localizedDescription)"
            }
        }
        if !remindersGranted {
            do {
                remindersGranted = try await eventStore.requestFullAccessToReminders()
            } catch {
                let msg = "Reminders access failed: \(error.localizedDescription)"
                lastError = lastError.map { "\($0) · \(msg)" } ?? msg
            }
        }
        refreshAuthorizationStatus()
        return calendarGranted || remindersGranted
        #else
        calendarAuth = .unsupported
        remindersAuth = .unsupported
        lastError = "EventKit is unavailable on this platform."
        return false
        #endif
    }

    /// Starts observing `.EKEventStoreChanged` so edits in Apple Calendar or Reminders
    /// automatically debounce-sync into Vesper.
    func startObserving(
        using client: APIClient,
        onSynced: (@MainActor (EventKitSyncResponse) -> Void)? = nil
    ) {
        autoSyncClient = client
        onSyncCompleted = onSynced

        #if canImport(EventKit)
        guard storeChangedObserver == nil else { return }
        storeChangedObserver = NotificationCenter.default.addObserver(
            forName: .EKEventStoreChanged,
            object: eventStore,
            queue: .main
        ) { [weak self] _ in
            Task { @MainActor [weak self] in
                self?.scheduleDebouncedSync()
            }
        }
        #endif
    }

    /// Stops observing `.EKEventStoreChanged` and cancels any pending debounced sync.
    func stopObserving() {
        debounceTask?.cancel()
        debounceTask = nil
        autoSyncClient = nil
        onSyncCompleted = nil
        if let observer = storeChangedObserver {
            NotificationCenter.default.removeObserver(observer)
            storeChangedObserver = nil
        }
    }

    private func scheduleDebouncedSync() {
        guard Date() >= suppressStoreChangedUntil else { return }
        guard autoSyncClient != nil else { return }
        debounceTask?.cancel()
        debounceTask = Task { @MainActor [weak self] in
            try? await Task.sleep(for: .seconds(2.5))
            guard !Task.isCancelled, let self, let client = self.autoSyncClient else { return }
            _ = await self.syncNow(using: client)
        }
    }

    /// Reads Apple Calendar events in `[-daysBack, +daysForward]` and Apple Reminders,
    /// pushes them to Vesper via `CalendarAPI.syncEventKit`, and writes back any approved
    /// `create_event` / `create_reminder` proposals returned by the server.
    @discardableResult
    func syncNow(
        using client: APIClient,
        daysBack: Int = 7,
        daysForward: Int = 30
    ) async -> EventKitSyncResponse? {
        guard !isSyncing else { return nil }
        isSyncing = true
        lastError = nil
        defer { isSyncing = false }

        #if canImport(EventKit)
        refreshAuthorizationStatus()
        if !calendarAuth.isAuthorized && !remindersAuth.isAuthorized {
            let granted = await requestAccess()
            if !granted {
                lastError = "Grant Calendar or Reminders access in System Settings \u{2192} Privacy & Security."
                return nil
            }
        }

        let now = Date()
        let cal = Calendar.current
        let windowStart = cal.date(byAdding: .day, value: -max(0, daysBack), to: cal.startOfDay(for: now))
            ?? now.addingTimeInterval(Double(-daysBack) * 86_400)
        let windowEnd = cal.date(byAdding: .day, value: max(1, daysForward), to: cal.startOfDay(for: now))
            ?? now.addingTimeInterval(Double(daysForward) * 86_400)

        let eventPayloads: [EventKitSyncEventPayload] = calendarAuth.isAuthorized
            ? readEvents(from: windowStart, to: windowEnd)
            : []

        let reminderPayloads: [EventKitSyncReminderPayload] = remindersAuth.isAuthorized
            ? await readReminders()
            : []

        let request = EventKitSyncRequest(
            sourceName: "Apple Calendar & Reminders",
            windowStart: calendarAuth.isAuthorized ? CalendarLogic.isoString(from: windowStart) : nil,
            windowEnd: calendarAuth.isAuthorized ? CalendarLogic.isoString(from: windowEnd) : nil,
            events: eventPayloads,
            reminders: reminderPayloads,
            pruneMissingReminders: remindersAuth.isAuthorized,
            approvedSince: lastApprovedCursor.map { CalendarLogic.isoString(from: $0) }
        )

        do {
            let response = try await client.send(CalendarAPI.syncEventKit(request))
            let writtenBack = writeBackApprovedProposals(response.approvedProposals)

            lastSyncedAt = Date()
            lastApprovedCursor = APIDate.parse(response.syncedAt) ?? Date()
            lastSyncedCounts = EventKitSyncCounts(
                eventsUpserted: response.eventsUpserted,
                eventsDeleted: response.eventsDeleted,
                remindersUpserted: response.remindersUpserted,
                remindersDeleted: response.remindersDeleted,
                writtenBack: writtenBack
            )
            onSyncCompleted?(response)
            return response
        } catch {
            lastError = (error as? APIError)?.userMessage ?? error.localizedDescription
            return nil
        }
        #else
        lastError = "EventKit is unavailable on this platform."
        return nil
        #endif
    }

    // MARK: - EventKit Read / Write Helpers

    #if canImport(EventKit)
    private static func mapAuthStatus(_ status: EKAuthorizationStatus) -> EventKitAuthStatus {
        switch status {
        case .notDetermined: return .notDetermined
        case .restricted: return .restricted
        case .denied: return .denied
        case .fullAccess: return .fullAccess
        case .writeOnly: return .writeOnly
        @unknown default: return .notDetermined
        }
    }

    private func readEvents(from start: Date, to end: Date) -> [EventKitSyncEventPayload] {
        let predicate = eventStore.predicateForEvents(withStart: start, end: end, calendars: nil)
        let ekEvents = eventStore.events(matching: predicate)
        return ekEvents.compactMap { ev -> EventKitSyncEventPayload? in
            guard let startDate = ev.startDate, let endDate = ev.endDate else { return nil }
            let baseID = ev.eventIdentifier ?? ev.calendarItemExternalIdentifier ?? UUID().uuidString
            let externalId: String
            if ev.hasRecurrenceRules {
                externalId = "\(baseID)@\(Int(startDate.timeIntervalSince1970))"
            } else {
                externalId = baseID
            }

            let attendees: [CalendarAttendee] = (ev.attendees ?? []).compactMap { participant in
                let rawURL = participant.url.absoluteString
                let email = rawURL.hasPrefix("mailto:")
                    ? String(rawURL.dropFirst("mailto:".count))
                    : rawURL
                let name = participant.name ?? ""
                guard !email.isEmpty || !name.isEmpty else { return nil }
                return CalendarAttendee(
                    email: email,
                    name: name,
                    status: Self.mapParticipantStatus(participant.participantStatus)
                )
            }

            return EventKitSyncEventPayload(
                externalId: externalId,
                calendarName: ev.calendar?.title ?? "Calendar",
                calendarColor: Self.hexColor(from: ev.calendar?.cgColor),
                title: ev.title ?? "(Untitled)",
                notes: ev.notes,
                location: ev.location,
                url: ev.url?.absoluteString,
                startAt: CalendarLogic.isoString(from: startDate),
                endAt: CalendarLogic.isoString(from: endDate),
                allDay: ev.isAllDay,
                timezone: ev.timeZone?.identifier ?? TimeZone.current.identifier,
                status: Self.mapEventStatus(ev.status),
                attendees: attendees.isEmpty ? nil : attendees,
                recurrenceRule: ev.recurrenceRules?.first?.description
            )
        }
    }

    private func readReminders() async -> [EventKitSyncReminderPayload] {
        let predicate = eventStore.predicateForReminders(in: nil)
        return await withCheckedContinuation { continuation in
            eventStore.fetchReminders(matching: predicate) { reminders in
                let mapped: [EventKitSyncReminderPayload] = (reminders ?? []).map { rem in
                    let dueDate: Date? = rem.dueDateComponents.flatMap { Calendar.current.date(from: $0) }
                    return EventKitSyncReminderPayload(
                        externalId: rem.calendarItemIdentifier,
                        listName: rem.calendar?.title ?? "Reminders",
                        title: rem.title ?? "(Untitled)",
                        notes: rem.notes,
                        dueAt: dueDate.map { CalendarLogic.isoString(from: $0) },
                        priority: rem.priority,
                        completed: rem.isCompleted,
                        completedAt: rem.completionDate.map { CalendarLogic.isoString(from: $0) }
                    )
                }
                continuation.resume(returning: mapped)
            }
        }
    }

    private func writeBackApprovedProposals(_ proposals: [CalendarProposal]) -> Int {
        guard !proposals.isEmpty else { return 0 }
        var written = 0

        for proposal in proposals where !writtenProposalIds.contains(proposal.id) {
            switch proposal.kind {
            case "create_event":
                guard calendarAuth.isAuthorized else { continue }
                if writeEventProposal(proposal) {
                    writtenProposalIds.insert(proposal.id)
                    written += 1
                }
            case "create_reminder":
                guard remindersAuth.isAuthorized else { continue }
                if writeReminderProposal(proposal) {
                    writtenProposalIds.insert(proposal.id)
                    written += 1
                }
            default:
                writtenProposalIds.insert(proposal.id)
            }
        }

        if written > 0 {
            suppressStoreChangedUntil = Date().addingTimeInterval(3.0)
        }
        return written
    }

    private func writeEventProposal(_ proposal: CalendarProposal) -> Bool {
        let payload = proposal.payload
        guard let title = payload["title"]?.stringValue, !title.isEmpty,
              let startISO = payload["start_at"]?.stringValue,
              let startDate = APIDate.parse(startISO)
        else {
            return false
        }

        let allDay: Bool = {
            if case .bool(let b) = payload["all_day"] { return b }
            return false
        }()
        let endDate: Date = {
            if let endISO = payload["end_at"]?.stringValue, let parsed = APIDate.parse(endISO), parsed > startDate {
                return parsed
            }
            return startDate.addingTimeInterval(allDay ? 86_400 : 3600)
        }()

        let targetCalendar: EKCalendar? = {
            if let requested = payload["calendar_name"]?.stringValue?.trimmingCharacters(in: .whitespacesAndNewlines),
               !requested.isEmpty,
               let match = eventStore.calendars(for: .event).first(where: {
                   $0.allowsContentModifications && $0.title.caseInsensitiveCompare(requested) == .orderedSame
               }) {
                return match
            }
            return eventStore.defaultCalendarForNewEvents
        }()
        guard let targetCalendar else { return false }

        let ekEvent = EKEvent(eventStore: eventStore)
        ekEvent.calendar = targetCalendar
        ekEvent.title = title
        ekEvent.startDate = startDate
        ekEvent.endDate = endDate
        ekEvent.isAllDay = allDay
        ekEvent.location = payload["location"]?.stringValue
        ekEvent.notes = payload["notes"]?.stringValue
        if let urlString = payload["url"]?.stringValue, let url = URL(string: urlString) {
            ekEvent.url = url
        }
        if let tzID = payload["timezone"]?.stringValue, let tz = TimeZone(identifier: tzID) {
            ekEvent.timeZone = tz
        }

        do {
            try eventStore.save(ekEvent, span: .thisEvent, commit: true)
            return true
        } catch {
            lastError = "Write-back event failed: \(error.localizedDescription)"
            return false
        }
    }

    private func writeReminderProposal(_ proposal: CalendarProposal) -> Bool {
        let payload = proposal.payload
        guard let title = payload["title"]?.stringValue, !title.isEmpty else {
            return false
        }

        let targetList: EKCalendar? = {
            if let requested = payload["list_name"]?.stringValue?.trimmingCharacters(in: .whitespacesAndNewlines),
               !requested.isEmpty,
               let match = eventStore.calendars(for: .reminder).first(where: {
                   $0.allowsContentModifications && $0.title.caseInsensitiveCompare(requested) == .orderedSame
               }) {
                return match
            }
            return eventStore.defaultCalendarForNewReminders()
        }()
        guard let targetList else { return false }

        let ekReminder = EKReminder(eventStore: eventStore)
        ekReminder.calendar = targetList
        ekReminder.title = title
        ekReminder.notes = payload["notes"]?.stringValue
        if case .int(let prio) = payload["priority"] {
            ekReminder.priority = max(0, min(9, prio))
        }
        if let dueISO = payload["due_at"]?.stringValue, let dueDate = APIDate.parse(dueISO) {
            ekReminder.dueDateComponents = Calendar.current.dateComponents(
                [.year, .month, .day, .hour, .minute],
                from: dueDate
            )
        }

        do {
            try eventStore.save(ekReminder, commit: true)
            return true
        } catch {
            lastError = "Write-back reminder failed: \(error.localizedDescription)"
            return false
        }
    }

    private static func mapEventStatus(_ status: EKEventStatus) -> String {
        switch status {
        case .confirmed: return "confirmed"
        case .tentative: return "tentative"
        case .canceled: return "cancelled"
        case .none: return "confirmed"
        @unknown default: return "confirmed"
        }
    }

    private static func mapParticipantStatus(_ status: EKParticipantStatus) -> String {
        switch status {
        case .accepted: return "accepted"
        case .declined: return "declined"
        case .tentative: return "tentative"
        case .pending: return "pending"
        default: return ""
        }
    }

    private static func hexColor(from cgColor: CGColor?) -> String {
        guard let cgColor,
              let srgb = CGColorSpace(name: CGColorSpace.sRGB),
              let converted = cgColor.converted(to: srgb, intent: .defaultIntent, options: nil),
              let comps = converted.components,
              comps.count >= 3
        else {
            return "#6366F1"
        }
        let r = max(0, min(255, Int((comps[0] * 255).rounded())))
        let g = max(0, min(255, Int((comps[1] * 255).rounded())))
        let b = max(0, min(255, Int((comps[2] * 255).rounded())))
        return String(format: "#%02X%02X%02X", r, g, b)
    }
    #endif
}
