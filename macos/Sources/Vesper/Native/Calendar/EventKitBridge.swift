import Foundation
import Observation
import os
import VesperCore
#if canImport(EventKit)
import CoreGraphics
import CoreLocation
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
    static let calendarFullAccessUsageKey = "NSCalendarsFullAccessUsageDescription"
    static let calendarLegacyUsageKey = "NSCalendarsUsageDescription"
    static let remindersFullAccessUsageKey = "NSRemindersFullAccessUsageDescription"
    static let remindersLegacyUsageKey = "NSRemindersUsageDescription"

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
    // `EKEventStore` is documented thread-safe for read queries; `nonisolated(unsafe)` lets the
    // nonisolated reminder-fetch helper invoke `fetchReminders(matching:completion:)` without
    // inheriting `@MainActor` isolation on EventKit's background callback queue.
    @ObservationIgnored nonisolated(unsafe) private let eventStore = EKEventStore()
    #endif

    init() {
        refreshAuthorizationStatus()
    }

    deinit {
        if let observer = storeChangedObserver {
            NotificationCenter.default.removeObserver(observer)
        }
    }

    /// Returns true when the bundle's `Info.plist` declares a non-empty usage description for
    /// either the macOS 14+ full-access key or the legacy fallback key.
    ///
    /// Checking before calling `EKEventStore.requestFullAccessTo*` prevents an uncatchable TCC
    /// privacy `SIGABRT` when running from an unbundled executable (e.g. `swift run` or tests).
    static func hasUsageDescription(
        primaryKey: String,
        fallbackKey: String,
        in bundle: Bundle = .main
    ) -> Bool {
        for key in [primaryKey, fallbackKey] {
            if let value = bundle.object(forInfoDictionaryKey: key) as? String,
               !value.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                return true
            }
        }
        return false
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
        refreshAuthorizationStatus()
        let hadCalendarAccess = calendarAuth.isAuthorized
        let hadRemindersAccess = remindersAuth.isAuthorized
        var calendarGranted = hadCalendarAccess
        var remindersGranted = hadRemindersAccess

        if !calendarGranted {
            if !Self.hasUsageDescription(
                primaryKey: Self.calendarFullAccessUsageKey,
                fallbackKey: Self.calendarLegacyUsageKey
            ) {
                lastError = "Launch the bundled Vesper.app to request Apple Calendar access (missing Info.plist usage description)."
            } else if calendarAuth == .notDetermined {
                do {
                    calendarGranted = try await eventStore.requestFullAccessToEvents()
                } catch {
                    lastError = "Calendar access failed: \(error.localizedDescription)"
                }
            }
        }
        if !remindersGranted {
            if !Self.hasUsageDescription(
                primaryKey: Self.remindersFullAccessUsageKey,
                fallbackKey: Self.remindersLegacyUsageKey
            ) {
                let msg = "Launch the bundled Vesper.app to request Apple Reminders access (missing Info.plist usage description)."
                lastError = lastError.map { "\($0) · \(msg)" } ?? msg
            } else if remindersAuth == .notDetermined {
                do {
                    remindersGranted = try await eventStore.requestFullAccessToReminders()
                } catch {
                    let msg = "Reminders access failed: \(error.localizedDescription)"
                    lastError = lastError.map { "\($0) · \(msg)" } ?? msg
                }
            }
        }
        refreshAuthorizationStatus()
        if (!hadCalendarAccess && calendarAuth.isAuthorized) || (!hadRemindersAccess && remindersAuth.isAuthorized) {
            eventStore.reset()
        }
        return calendarAuth.isAuthorized || remindersAuth.isAuthorized || calendarGranted || remindersGranted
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
        if calendarAuth == .notDetermined || remindersAuth == .notDetermined
            || (!calendarAuth.isAuthorized && !remindersAuth.isAuthorized)
        {
            _ = await requestAccess()
        }
        if !calendarAuth.isAuthorized && !remindersAuth.isAuthorized {
            if lastError == nil {
                lastError = "Grant Calendar or Reminders access in System Settings \u{2192} Privacy & Security."
            }
            return nil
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
            ? await Self.fetchReminderPayloads(from: eventStore)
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

    // MARK: - Nonisolated Background Callback Bridge

    /// Bridges an Objective-C/background-queue completion callback into Swift Concurrency strictly
    /// off `@MainActor`, with a lock-protected one-shot guard so repeated callbacks cannot trap
    /// `CheckedContinuation`.
    ///
    /// In Swift 6, passing a closure formed inside a `@MainActor` method (or containing nested
    /// `.map`/`.flatMap` closures) to `EKEventStore.fetchReminders(matching:completion:)` compiles
    /// `_swift_task_isCurrentExecutor` assertions into the closures. EventKit delivers reminders on
    /// its private background queue, hitting `_swift_task_reportUnexpectedExecutor` (`SIGTRAP`).
    /// Keeping the continuation callback and mapping `nonisolated` prevents that crash.
    nonisolated static func awaitOneShotCallback<Raw, Mapped: Sendable>(
        fallback: Mapped,
        start: @Sendable (@escaping @Sendable (Raw?) -> Void) -> Void,
        transform: @Sendable @escaping (Raw) -> Mapped
    ) async -> Mapped {
        await withCheckedContinuation { continuation in
            let resumed = OSAllocatedUnfairLock(initialState: false)
            start { raw in
                let shouldResume = resumed.withLock { alreadyResumed -> Bool in
                    if alreadyResumed { return false }
                    alreadyResumed = true
                    return true
                }
                guard shouldResume else { return }
                let mapped = raw.map(transform) ?? fallback
                continuation.resume(returning: mapped)
            }
        }
    }

    /// Formats a recurring event occurrence external ID without trapping on non-finite or
    /// out-of-range `Date` timestamps from malformed external invites.
    nonisolated static func recurrenceOccurrenceExternalId(baseId: String, startDate: Date) -> String {
        let ts = startDate.timeIntervalSince1970
        guard ts.isFinite, ts >= -62_135_596_800, ts <= 253_402_300_799 else {
            return baseId
        }
        return "\(baseId)@\(Int64(ts.rounded(.towardZero)))"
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
        let isoFormatter = ISO8601DateFormatter()
        isoFormatter.formatOptions = [.withInternetDateTime]
        isoFormatter.timeZone = TimeZone(secondsFromGMT: 0)

        var out: [EventKitSyncEventPayload] = []
        out.reserveCapacity(ekEvents.count)
        for ev in ekEvents {
            guard let startDate = ev.startDate, let endDate = ev.endDate else { continue }
            let baseID = ev.eventIdentifier ?? ev.calendarItemExternalIdentifier ?? UUID().uuidString
            let externalId = ev.hasRecurrenceRules
                ? Self.recurrenceOccurrenceExternalId(baseId: baseID, startDate: startDate)
                : baseID

            var attendees: [CalendarAttendee] = []
            if let participants = ev.attendees {
                attendees.reserveCapacity(participants.count)
                for participant in participants {
                    let rawURL = Self.safeParticipantURLString(participant)
                    let email = rawURL.hasPrefix("mailto:")
                        ? String(rawURL.dropFirst("mailto:".count))
                        : rawURL
                    let name = participant.name ?? ""
                    guard !email.isEmpty || !name.isEmpty else { continue }
                    attendees.append(
                        CalendarAttendee(
                            email: email,
                            name: name,
                            status: Self.mapParticipantStatus(participant.participantStatus)
                        )
                    )
                }
            }

            let structuredLoc = ev.structuredLocation
            let structuredGeo = structuredLoc?.geoLocation?.coordinate
            out.append(
                EventKitSyncEventPayload(
                    externalId: externalId,
                    calendarName: ev.calendar?.title ?? "Calendar",
                    calendarColor: Self.hexColor(from: ev.calendar?.cgColor),
                    title: ev.title ?? "(Untitled)",
                    notes: ev.notes,
                    location: ev.location,
                    locationTitle: structuredLoc?.title,
                    locationLat: structuredGeo?.latitude,
                    locationLng: structuredGeo?.longitude,
                    url: ev.url?.absoluteString,
                    startAt: isoFormatter.string(from: startDate),
                    endAt: isoFormatter.string(from: endDate),
                    allDay: ev.isAllDay,
                    timezone: ev.timeZone?.identifier ?? TimeZone.current.identifier,
                    status: Self.mapEventStatus(ev.status),
                    attendees: attendees.isEmpty ? nil : attendees,
                    recurrenceRule: ev.recurrenceRules?.first?.description
                )
            )
        }
        return out
    }

    /// Reads `EKParticipant.URL` defensively because Objective-C can return `nil` for some
    /// Exchange/subscribed-calendar participants despite the header's nonnull annotation.
    private static func safeParticipantURLString(_ participant: EKParticipant) -> String {
        guard participant.responds(to: Selector(("URL"))),
              let url = participant.value(forKey: "URL") as? URL
        else {
            return ""
        }
        return url.absoluteString
    }

    private nonisolated static func fetchReminderPayloads(
        from store: EKEventStore
    ) async -> [EventKitSyncReminderPayload] {
        nonisolated(unsafe) let capturedStore = store
        nonisolated(unsafe) let predicate = store.predicateForReminders(in: nil)
        return await awaitOneShotCallback(
            fallback: [],
            start: { completion in
                _ = capturedStore.fetchReminders(matching: predicate, completion: completion)
            },
            transform: { reminders in
                Self.mapReminders(reminders)
            }
        )
    }

    private nonisolated static func mapReminders(_ reminders: [EKReminder]) -> [EventKitSyncReminderPayload] {
        let calendar = Calendar.current
        let isoFormatter = ISO8601DateFormatter()
        isoFormatter.formatOptions = [.withInternetDateTime]
        isoFormatter.timeZone = TimeZone(secondsFromGMT: 0)

        var out: [EventKitSyncReminderPayload] = []
        out.reserveCapacity(reminders.count)
        for rem in reminders {
            let dueISO: String?
            if let comps = rem.dueDateComponents, let dueDate = calendar.date(from: comps) {
                dueISO = isoFormatter.string(from: dueDate)
            } else {
                dueISO = nil
            }
            let completedISO: String?
            if let completedAt = rem.completionDate {
                completedISO = isoFormatter.string(from: completedAt)
            } else {
                completedISO = nil
            }
            out.append(
                EventKitSyncReminderPayload(
                    externalId: rem.calendarItemIdentifier,
                    listName: rem.calendar?.title ?? "Reminders",
                    title: rem.title ?? "(Untitled)",
                    notes: rem.notes,
                    dueAt: dueISO,
                    priority: rem.priority,
                    completed: rem.isCompleted,
                    completedAt: completedISO
                )
            )
        }
        return out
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
        if let lat = payload["location_lat"]?.doubleValue,
           let lng = payload["location_lng"]?.doubleValue {
            let locTitle = payload["location_title"]?.stringValue ?? payload["location"]?.stringValue ?? title
            let structured = EKStructuredLocation(title: locTitle)
            structured.geoLocation = CLLocation(latitude: lat, longitude: lng)
            ekEvent.structuredLocation = structured
        }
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
