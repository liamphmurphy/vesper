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

/// Coalesces concurrent sync triggers so a `syncSoon()` or `syncNow()` arriving while a
/// sync pass is already in flight latches a single follow-up pass instead of being dropped.
struct EventKitSyncCoalescer: Sendable, Equatable {
    private(set) var isSyncing: Bool = false
    private(set) var needsResync: Bool = false

    /// Attempts to begin a sync pass. Returns `true` if the caller should execute the pass;
    /// returns `false` and latches `needsResync` if a pass is already in flight.
    mutating func beginSync() -> Bool {
        if isSyncing {
            needsResync = true
            return false
        }
        isSyncing = true
        needsResync = false
        return true
    }

    /// Records an external sync trigger (such as `syncSoon()`). Returns `true` if the caller
    /// should schedule a sync now, or `false` if a pass is already running (latching `needsResync`).
    mutating func requestSync() -> Bool {
        if isSyncing {
            needsResync = true
            return false
        }
        return true
    }

    /// Completes the active sync pass and returns whether a follow-up pass was latched.
    mutating func endSync() -> Bool {
        isSyncing = false
        let shouldResync = needsResync
        needsResync = false
        return shouldResync
    }

    mutating func reset() {
        needsResync = false
    }
}

/// Bridges Apple's native EventKit (`EKEventStore`) with the Vesper Calendar API:
/// requests permissions, pushes local Calendar events & Reminders into Vesper,
/// applies the changes Vesper queued for Apple (creates, edits, deletes, completions)
/// and acknowledges them, and auto-debounces syncs when `.EKEventStoreChanged` fires.
///
/// One shared bridge runs for the whole app once Apple access was granted, so changes
/// made in Vesper (by the person, a persona or the iOS companion) reach Apple without
/// the Calendar screen being open.
@MainActor
@Observable
final class EventKitBridge {
    static let shared = EventKitBridge()

    /// Catches Vesper changes whose live notification was missed (for example while asleep).
    static let backgroundSyncInterval: Duration = .seconds(300)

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

    @ObservationIgnored private var autoSyncClient: APIClient? = nil
    @ObservationIgnored private var periodicSyncTask: Task<Void, Never>? = nil
    /// Acknowledgements for changes already applied to Apple that didn't reach the server.
    /// They go out before the next sync asks for work, or the server would hand the same
    /// creates back and Apple would get duplicates.
    @ObservationIgnored private var unsentAcks: [CalendarWritebackAck] = []
    @ObservationIgnored private var onSyncCompleted: (@MainActor (EventKitSyncResponse) -> Void)? = nil
    @ObservationIgnored private var debounceTask: Task<Void, Never>? = nil
    @ObservationIgnored private var syncCoalescer = EventKitSyncCoalescer()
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
        periodicSyncTask?.cancel()
        periodicSyncTask = nil
        syncCoalescer.reset()
        autoSyncClient = nil
        onSyncCompleted = nil
        if let observer = storeChangedObserver {
            NotificationCenter.default.removeObserver(observer)
            storeChangedObserver = nil
        }
    }

    /// Keeps Apple and Vesper in step for the whole app session, once the person granted
    /// access earlier. Never prompts: a first-time grant happens from the Calendar screen.
    func startBackgroundSync(using client: APIClient) {
        if periodicSyncTask != nil, autoSyncClient === client { return }
        refreshAuthorizationStatus()
        guard calendarAuth.isAuthorized || remindersAuth.isAuthorized else { return }
        startObserving(using: client, onSynced: onSyncCompleted)
        periodicSyncTask?.cancel()
        periodicSyncTask = Task { @MainActor [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(for: Self.backgroundSyncInterval)
                guard !Task.isCancelled, let self, let client = self.autoSyncClient else { return }
                _ = await self.syncNow(using: client)
            }
        }
        syncSoon()
    }

    /// The Calendar screen's reload hook; the background sync keeps running after it closes.
    func setSyncCompletedHandler(_ handler: (@MainActor (EventKitSyncResponse) -> Void)?) {
        onSyncCompleted = handler
    }

    /// Syncs shortly, e.g. when the server says Vesper queued a change for Apple. Unlike a
    /// store-changed notification this isn't an echo of our own write, so it isn't suppressed.
    func syncSoon() {
        guard syncCoalescer.requestSync() else { return }
        scheduleDebouncedSync(respectingSuppression: false)
    }

    private func scheduleDebouncedSync(respectingSuppression: Bool = true) {
        if respectingSuppression {
            guard Date() >= suppressStoreChangedUntil else { return }
        }
        guard autoSyncClient != nil else { return }
        debounceTask?.cancel()
        debounceTask = Task { @MainActor [weak self] in
            try? await Task.sleep(for: .seconds(2.5))
            guard !Task.isCancelled, let self, let client = self.autoSyncClient else { return }
            _ = await self.syncNow(using: client)
        }
    }

    /// Reads Apple Calendar events in `[-daysBack, +daysForward]` and Apple Reminders,
    /// pushes them to Vesper via `CalendarAPI.syncEventKit`, applies the Vesper changes the
    /// server returns to Apple, and acknowledges each one.
    @discardableResult
    func syncNow(
        using client: APIClient,
        daysBack: Int = 7,
        daysForward: Int = 30
    ) async -> EventKitSyncResponse? {
        guard syncCoalescer.beginSync() else { return nil }
        isSyncing = true
        lastError = nil
        defer {
            isSyncing = false
            if syncCoalescer.endSync() {
                let followUpClient = autoSyncClient ?? client
                Task { @MainActor [weak self] in
                    _ = await self?.syncNow(
                        using: followUpClient,
                        daysBack: daysBack,
                        daysForward: daysForward
                    )
                }
            }
        }

        #if canImport(EventKit)
        refreshAuthorizationStatus()
        if calendarAuth == .notDetermined || remindersAuth == .notDetermined
            || (!calendarAuth.isAuthorized && !remindersAuth.isAuthorized)
        {
            _ = await requestAccess()
        }
        if !calendarAuth.isAuthorized && !remindersAuth.isAuthorized {
            syncCoalescer.reset()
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
            pruneMissingReminders: remindersAuth.isAuthorized
        )

        do {
            if !unsentAcks.isEmpty {
                _ = try await client.send(CalendarAPI.ackEventKitWritebacks(CalendarWritebackAckBody(results: unsentAcks)))
                unsentAcks = []
            }
            let response = try await client.send(CalendarAPI.syncEventKit(request))
            let acks = applyWritebacks(response.writebacks)
            if !acks.isEmpty {
                do {
                    _ = try await client.send(CalendarAPI.ackEventKitWritebacks(CalendarWritebackAckBody(results: acks)))
                } catch {
                    unsentAcks = acks
                    throw error
                }
            }
            let writtenBack = acks.filter(\.ok).count
            if let failed = acks.first(where: { !$0.ok }), let message = failed.error {
                lastError = "Couldn't update Apple: \(message)"
            } else if response.writebacksFailed > 0 {
                let n = response.writebacksFailed
                lastError = "\(n) Vesper change\(n == 1 ? "" : "s") couldn't be written to Apple Calendar or Reminders."
            }

            lastSyncedAt = Date()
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
        syncCoalescer.reset()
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

    /// Computes the canonical external ID for an Apple Calendar event, matching the format
    /// used during import so rescheduled recurring occurrences keep Vesper's `external_id` in sync.
    nonisolated static func canonicalEventExternalId(
        baseId: String,
        startDate: Date?,
        hasRecurrenceRules: Bool
    ) -> String {
        if hasRecurrenceRules, let startDate {
            return recurrenceOccurrenceExternalId(baseId: baseId, startDate: startDate)
        }
        return baseId
    }

    /// User-facing error when a writeback targets a read-only Apple Calendar or Reminders list.
    nonisolated static func readOnlyErrorMessage(calendarTitle: String?, kind: String) -> String {
        let fallback = kind == "reminder" ? "Reminders" : "Calendar"
        let appName = kind == "reminder" ? "Apple Reminders" : "Apple Calendar"
        return "\u{201C}\(calendarTitle ?? fallback)\u{201D} is read-only in \(appName)"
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
            let externalId = Self.canonicalEventExternalId(
                baseId: baseID,
                startDate: startDate,
                hasRecurrenceRules: ev.hasRecurrenceRules
            )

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
                    recurrenceRule: ev.recurrenceRules?.first?.description,
                    lastModifiedAt: ev.lastModifiedDate.map { isoFormatter.string(from: $0) }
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
                    completedAt: completedISO,
                    lastModifiedAt: rem.lastModifiedDate.map { isoFormatter.string(from: $0) }
                )
            )
        }
        return out
    }

    /// Applies the changes Vesper queued for Apple and returns one acknowledgement per change
    /// attempted. Changes for a store without access are left queued, unacknowledged.
    private func applyWritebacks(_ writebacks: [CalendarWriteback]) -> [CalendarWritebackAck] {
        guard !writebacks.isEmpty else { return [] }
        var acks: [CalendarWritebackAck] = []
        for wb in writebacks {
            switch wb.itemKind {
            case "event":
                guard calendarAuth.isAuthorized else { continue }
                acks.append(applyEventWriteback(wb))
            case "reminder":
                guard remindersAuth.isAuthorized else { continue }
                acks.append(applyReminderWriteback(wb))
            default:
                acks.append(.failed(wb, "Unknown item kind \(wb.itemKind)"))
            }
        }
        if acks.contains(where: \.ok) {
            // Our own saves fire .EKEventStoreChanged; don't answer them with another sync.
            suppressStoreChangedUntil = Date().addingTimeInterval(3.0)
        }
        return acks
    }

    private func applyEventWriteback(_ wb: CalendarWriteback) -> CalendarWritebackAck {
        do {
            switch wb.op {
            case "create":
                guard let event = wb.event else { return .failed(wb, "Missing event") }
                let ekEvent = EKEvent(eventStore: eventStore)
                guard let target = writableCalendar(named: event.calendarName, for: .event)
                    ?? eventStore.defaultCalendarForNewEvents
                else {
                    return .failed(wb, "No Apple calendar accepts new events")
                }
                ekEvent.calendar = target
                guard fill(ekEvent, from: event) else { return .failed(wb, "Invalid event dates") }
                try eventStore.save(ekEvent, span: .thisEvent, commit: true)
                guard let id = ekEvent.eventIdentifier ?? ekEvent.calendarItemExternalIdentifier else {
                    return .failed(wb, "Apple didn't return an identifier for the new event")
                }
                return .applied(wb, externalId: id, calendarName: target.title)
            case "update":
                guard let event = wb.event else { return .failed(wb, "Missing event") }
                // Already gone from Apple: its next sync removes it from Vesper too.
                guard let ekEvent = findEvent(externalId: wb.externalId) else { return .applied(wb) }
                guard ekEvent.calendar?.allowsContentModifications ?? false else {
                    return .failed(wb, Self.readOnlyErrorMessage(calendarTitle: ekEvent.calendar?.title, kind: "event"))
                }
                if event.calendarName.caseInsensitiveCompare(ekEvent.calendar?.title ?? "") != .orderedSame,
                   let moved = writableCalendar(named: event.calendarName, for: .event) {
                    ekEvent.calendar = moved
                }
                guard fill(ekEvent, from: event) else { return .failed(wb, "Invalid event dates") }
                try eventStore.save(ekEvent, span: .thisEvent, commit: true)
                let updatedExternalId: String?
                if let baseID = ekEvent.eventIdentifier ?? ekEvent.calendarItemExternalIdentifier {
                    updatedExternalId = Self.canonicalEventExternalId(
                        baseId: baseID,
                        startDate: ekEvent.startDate,
                        hasRecurrenceRules: ekEvent.hasRecurrenceRules
                    )
                } else {
                    updatedExternalId = nil
                }
                return .applied(wb, externalId: updatedExternalId, calendarName: ekEvent.calendar?.title)
            case "delete":
                guard let ekEvent = findEvent(externalId: wb.externalId) else { return .applied(wb) }
                guard ekEvent.calendar?.allowsContentModifications ?? false else {
                    return .failed(wb, Self.readOnlyErrorMessage(calendarTitle: ekEvent.calendar?.title, kind: "event"))
                }
                try eventStore.remove(ekEvent, span: .thisEvent, commit: true)
                return .applied(wb)
            default:
                return .failed(wb, "Unknown change \(wb.op)")
            }
        } catch {
            return .failed(wb, error.localizedDescription)
        }
    }

    private func applyReminderWriteback(_ wb: CalendarWriteback) -> CalendarWritebackAck {
        do {
            switch wb.op {
            case "create":
                guard let reminder = wb.reminder else { return .failed(wb, "Missing reminder") }
                guard let list = writableCalendar(named: reminder.listName, for: .reminder)
                    ?? eventStore.defaultCalendarForNewReminders()
                else {
                    return .failed(wb, "No Apple Reminders list accepts new reminders")
                }
                let ekReminder = EKReminder(eventStore: eventStore)
                ekReminder.calendar = list
                fill(ekReminder, from: reminder)
                try eventStore.save(ekReminder, commit: true)
                return .applied(wb, externalId: ekReminder.calendarItemIdentifier, calendarName: list.title)
            case "update":
                guard let reminder = wb.reminder else { return .failed(wb, "Missing reminder") }
                guard let ekReminder = eventStore.calendarItem(withIdentifier: wb.externalId) as? EKReminder else {
                    return .applied(wb)
                }
                guard ekReminder.calendar?.allowsContentModifications ?? false else {
                    return .failed(wb, Self.readOnlyErrorMessage(calendarTitle: ekReminder.calendar?.title, kind: "reminder"))
                }
                if reminder.listName.caseInsensitiveCompare(ekReminder.calendar?.title ?? "") != .orderedSame,
                   let moved = writableCalendar(named: reminder.listName, for: .reminder) {
                    ekReminder.calendar = moved
                }
                fill(ekReminder, from: reminder)
                try eventStore.save(ekReminder, commit: true)
                return .applied(wb)
            case "delete":
                guard let ekReminder = eventStore.calendarItem(withIdentifier: wb.externalId) as? EKReminder else {
                    return .applied(wb)
                }
                guard ekReminder.calendar?.allowsContentModifications ?? false else {
                    return .failed(wb, Self.readOnlyErrorMessage(calendarTitle: ekReminder.calendar?.title, kind: "reminder"))
                }
                try eventStore.remove(ekReminder, commit: true)
                return .applied(wb)
            default:
                return .failed(wb, "Unknown change \(wb.op)")
            }
        } catch {
            return .failed(wb, error.localizedDescription)
        }
    }

    private func writableCalendar(named name: String, for type: EKEntityType) -> EKCalendar? {
        let wanted = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !wanted.isEmpty else { return nil }
        return eventStore.calendars(for: type).first {
            $0.allowsContentModifications && $0.title.caseInsensitiveCompare(wanted) == .orderedSame
        }
    }

    /// Finds the Apple event (or the one occurrence of a repeating event) an external ID names.
    private func findEvent(externalId: String) -> EKEvent? {
        let (baseId, occurrenceStart) = CalendarLogic.splitOccurrenceExternalId(externalId)
        guard let occurrenceStart else {
            return eventStore.event(withIdentifier: baseId)
                ?? eventStore.calendarItems(withExternalIdentifier: baseId).compactMap { $0 as? EKEvent }.first
        }
        let seconds = Int64(occurrenceStart.timeIntervalSince1970)
        let predicate = eventStore.predicateForEvents(
            withStart: occurrenceStart.addingTimeInterval(-1),
            end: occurrenceStart.addingTimeInterval(1),
            calendars: nil
        )
        return eventStore.events(matching: predicate).first { ev in
            guard let start = ev.startDate else { return false }
            let id = ev.eventIdentifier ?? ev.calendarItemExternalIdentifier ?? ""
            return id == baseId && Int64(start.timeIntervalSince1970.rounded(.towardZero)) == seconds
        }
    }

    /// Copies Vesper's event onto an Apple event. Returns false for unusable dates.
    private func fill(_ ekEvent: EKEvent, from event: CalendarEvent) -> Bool {
        guard let start = APIDate.parse(event.startAt) else { return false }
        let end = APIDate.parse(event.endAt).flatMap { $0 > start ? $0 : nil }
            ?? start.addingTimeInterval(event.allDay ? 86_400 : 3600)
        ekEvent.title = event.title
        ekEvent.notes = event.notes.isEmpty ? nil : event.notes
        ekEvent.isAllDay = event.allDay
        ekEvent.startDate = start
        ekEvent.endDate = end
        if !event.allDay, let tz = TimeZone(identifier: event.timezone) {
            ekEvent.timeZone = tz
        }
        ekEvent.url = event.url.isEmpty ? nil : URL(string: event.url)
        if let lat = event.locationLat, let lng = event.locationLng {
            let title = [event.locationTitle, event.location, event.title].first { !$0.isEmpty } ?? event.title
            let structured = EKStructuredLocation(title: title)
            structured.geoLocation = CLLocation(latitude: lat, longitude: lng)
            ekEvent.structuredLocation = structured
            ekEvent.location = event.location.isEmpty ? nil : event.location
        } else {
            ekEvent.structuredLocation = nil
            ekEvent.location = event.location.isEmpty ? nil : event.location
        }
        return true
    }

    /// Copies Vesper's reminder onto an Apple reminder. An unchanged due date is left alone,
    /// so a date-only Apple reminder doesn't turn into one due at midnight.
    private func fill(_ ekReminder: EKReminder, from reminder: CalendarReminder) {
        ekReminder.title = reminder.title
        ekReminder.notes = reminder.notes.isEmpty ? nil : reminder.notes
        ekReminder.priority = max(0, min(9, reminder.priority))
        let calendar = Calendar.current
        let current = ekReminder.dueDateComponents.flatMap { calendar.date(from: $0) }
        let wanted = reminder.dueAt.flatMap(APIDate.parse)
        if current != wanted {
            ekReminder.dueDateComponents = wanted.map {
                calendar.dateComponents([.year, .month, .day, .hour, .minute], from: $0)
            }
        }
        if ekReminder.isCompleted != reminder.completed {
            ekReminder.isCompleted = reminder.completed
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
