import Foundation
import Observation
import VesperClient

/// Logical grouping of queued offline actions for UI inspection and filtering.
public typealias OfflineActionCategory = OqActionCategory

extension OqActionCategory: RawRepresentable, Codable, CaseIterable {
    public static let allCases: [OqActionCategory] = [.capture, .chat, .calendar, .places]

    public var rawValue: String {
        switch self {
        case .capture: "capture"
        case .chat: "chat"
        case .calendar: "calendar"
        case .places: "places"
        }
    }

    public init?(rawValue: String) {
        switch rawValue {
        case "capture": self = .capture
        case "chat": self = .chat
        case "calendar": self = .calendar
        case "places": self = .places
        default: return nil
        }
    }

    public var label: String {
        switch self {
        case .capture: return "Quick Captures"
        case .chat: return "Chat Drafts"
        case .calendar: return "Calendar & Reminders"
        case .places: return "Saved Places"
        }
    }
}

/// A user-authored action queued while offline (flight mode or unreachable Mac) to replay automatically
/// once an `APIClient` reconnects.
public enum OfflineQueuedAction: Codable, Sendable, Equatable, Identifiable {
    case quickCapture(id: UUID, text: String, createdAt: Date)
    case chatDraft(id: UUID, chatId: String, body: String, createdAt: Date)
    case createCalendarEvent(id: UUID, localId: String, payload: CreateCalendarEventBody, createdAt: Date)
    case updateCalendarEvent(id: UUID, eventId: String, title: String?, payload: UpdateCalendarEventBody, createdAt: Date)
    case deleteCalendarEvent(id: UUID, eventId: String, title: String, createdAt: Date)
    case createCalendarReminder(id: UUID, localId: String, payload: CreateCalendarReminderBody, createdAt: Date)
    case updateCalendarReminder(id: UUID, reminderId: String, title: String?, payload: UpdateCalendarReminderBody, createdAt: Date)
    case deleteCalendarReminder(id: UUID, reminderId: String, title: String, createdAt: Date)
    case upsertSavedPlace(id: UUID, localId: String?, payload: UpsertSavedPlaceBody, createdAt: Date)
    case deleteSavedPlace(id: UUID, placeId: String, label: String, createdAt: Date)

    public var id: UUID {
        switch self {
        case .quickCapture(let id, _, _),
             .chatDraft(let id, _, _, _),
             .createCalendarEvent(let id, _, _, _),
             .updateCalendarEvent(let id, _, _, _, _),
             .deleteCalendarEvent(let id, _, _, _),
             .createCalendarReminder(let id, _, _, _),
             .updateCalendarReminder(let id, _, _, _, _),
             .deleteCalendarReminder(let id, _, _, _),
             .upsertSavedPlace(let id, _, _, _),
             .deleteSavedPlace(let id, _, _, _):
            return id
        }
    }

    public var createdAt: Date {
        switch self {
        case .quickCapture(_, _, let at),
             .chatDraft(_, _, _, let at),
             .createCalendarEvent(_, _, _, let at),
             .updateCalendarEvent(_, _, _, _, let at),
             .deleteCalendarEvent(_, _, _, let at),
             .createCalendarReminder(_, _, _, let at),
             .updateCalendarReminder(_, _, _, _, let at),
             .deleteCalendarReminder(_, _, _, let at),
             .upsertSavedPlace(_, _, _, let at),
             .deleteSavedPlace(_, _, _, let at):
            return at
        }
    }

    public var category: OfflineActionCategory {
        switch self {
        case .quickCapture:
            return .capture
        case .chatDraft:
            return .chat
        case .createCalendarEvent, .updateCalendarEvent, .deleteCalendarEvent,
             .createCalendarReminder, .updateCalendarReminder, .deleteCalendarReminder:
            return .calendar
        case .upsertSavedPlace, .deleteSavedPlace:
            return .places
        }
    }

    public var kindLabel: String {
        oqActionKindLabel(record: toRustRecord())
    }

    public var systemImage: String {
        oqActionSystemImage(kind: rustKind)
    }

    public var summary: String {
        oqActionSummary(record: toRustRecord())
    }

    fileprivate var rustKind: OqActionKind {
        switch self {
        case .quickCapture: return .quickCapture
        case .chatDraft: return .chatDraft
        case .createCalendarEvent: return .createCalendarEvent
        case .updateCalendarEvent: return .updateCalendarEvent
        case .deleteCalendarEvent: return .deleteCalendarEvent
        case .createCalendarReminder: return .createCalendarReminder
        case .updateCalendarReminder: return .updateCalendarReminder
        case .deleteCalendarReminder: return .deleteCalendarReminder
        case .upsertSavedPlace: return .upsertSavedPlace
        case .deleteSavedPlace: return .deleteSavedPlace
        }
    }

    fileprivate func toRustRecord() -> OqActionRecord {
        let createdAtMs = Int64((createdAt.timeIntervalSince1970 * 1000.0).rounded())
        let cat = category

        switch self {
        case .quickCapture(let id, let text, _):
            return OqActionRecord(
                id: id.uuidString, kind: .quickCapture, category: cat,
                targetId: nil, localId: nil, label: nil, text: text, payloadJson: nil,
                createdAtMs: createdAtMs, retryCount: 0, status: .pending, lastError: nil
            )
        case .chatDraft(let id, let chatId, let body, _):
            return OqActionRecord(
                id: id.uuidString, kind: .chatDraft, category: cat,
                targetId: chatId, localId: nil, label: nil, text: body, payloadJson: nil,
                createdAtMs: createdAtMs, retryCount: 0, status: .pending, lastError: nil
            )
        case .createCalendarEvent(let id, let localId, let payload, _):
            return OqActionRecord(
                id: id.uuidString, kind: .createCalendarEvent, category: cat,
                targetId: nil, localId: localId, label: nil, text: nil,
                payloadJson: Self.encodeJSON(payload),
                createdAtMs: createdAtMs, retryCount: 0, status: .pending, lastError: nil
            )
        case .updateCalendarEvent(let id, let eventId, let title, let payload, _):
            return OqActionRecord(
                id: id.uuidString, kind: .updateCalendarEvent, category: cat,
                targetId: eventId, localId: nil, label: title, text: nil,
                payloadJson: Self.encodeJSON(payload),
                createdAtMs: createdAtMs, retryCount: 0, status: .pending, lastError: nil
            )
        case .deleteCalendarEvent(let id, let eventId, let title, _):
            return OqActionRecord(
                id: id.uuidString, kind: .deleteCalendarEvent, category: cat,
                targetId: eventId, localId: nil, label: title, text: nil, payloadJson: nil,
                createdAtMs: createdAtMs, retryCount: 0, status: .pending, lastError: nil
            )
        case .createCalendarReminder(let id, let localId, let payload, _):
            return OqActionRecord(
                id: id.uuidString, kind: .createCalendarReminder, category: cat,
                targetId: nil, localId: localId, label: nil, text: nil,
                payloadJson: Self.encodeJSON(payload),
                createdAtMs: createdAtMs, retryCount: 0, status: .pending, lastError: nil
            )
        case .updateCalendarReminder(let id, let reminderId, let title, let payload, _):
            return OqActionRecord(
                id: id.uuidString, kind: .updateCalendarReminder, category: cat,
                targetId: reminderId, localId: nil, label: title, text: nil,
                payloadJson: Self.encodeJSON(payload),
                createdAtMs: createdAtMs, retryCount: 0, status: .pending, lastError: nil
            )
        case .deleteCalendarReminder(let id, let reminderId, let title, _):
            return OqActionRecord(
                id: id.uuidString, kind: .deleteCalendarReminder, category: cat,
                targetId: reminderId, localId: nil, label: title, text: nil, payloadJson: nil,
                createdAtMs: createdAtMs, retryCount: 0, status: .pending, lastError: nil
            )
        case .upsertSavedPlace(let id, let localId, let payload, _):
            return OqActionRecord(
                id: id.uuidString, kind: .upsertSavedPlace, category: cat,
                targetId: payload.id, localId: localId, label: nil, text: nil,
                payloadJson: Self.encodeJSON(payload),
                createdAtMs: createdAtMs, retryCount: 0, status: .pending, lastError: nil
            )
        case .deleteSavedPlace(let id, let placeId, let label, _):
            return OqActionRecord(
                id: id.uuidString, kind: .deleteSavedPlace, category: cat,
                targetId: placeId, localId: nil, label: label, text: nil, payloadJson: nil,
                createdAtMs: createdAtMs, retryCount: 0, status: .pending, lastError: nil
            )
        }
    }

    fileprivate static func fromRustRecord(_ rec: OqActionRecord) -> OfflineQueuedAction? {
        let uuid = UUID(uuidString: rec.id) ?? UUID()
        let createdAt = Date(timeIntervalSince1970: Double(rec.createdAtMs) / 1000.0)
        switch rec.kind {
        case .quickCapture:
            return .quickCapture(id: uuid, text: rec.text ?? "", createdAt: createdAt)
        case .chatDraft:
            return .chatDraft(id: uuid, chatId: rec.targetId ?? "", body: rec.text ?? "", createdAt: createdAt)
        case .createCalendarEvent:
            guard let body: CreateCalendarEventBody = decodeJSON(rec.payloadJson) else { return nil }
            return .createCalendarEvent(id: uuid, localId: rec.localId ?? "", payload: body, createdAt: createdAt)
        case .updateCalendarEvent:
            guard let body: UpdateCalendarEventBody = decodeJSON(rec.payloadJson) else { return nil }
            return .updateCalendarEvent(id: uuid, eventId: rec.targetId ?? "", title: rec.label, payload: body, createdAt: createdAt)
        case .deleteCalendarEvent:
            return .deleteCalendarEvent(id: uuid, eventId: rec.targetId ?? "", title: rec.label ?? "", createdAt: createdAt)
        case .createCalendarReminder:
            guard let body: CreateCalendarReminderBody = decodeJSON(rec.payloadJson) else { return nil }
            return .createCalendarReminder(id: uuid, localId: rec.localId ?? "", payload: body, createdAt: createdAt)
        case .updateCalendarReminder:
            guard let body: UpdateCalendarReminderBody = decodeJSON(rec.payloadJson) else { return nil }
            return .updateCalendarReminder(id: uuid, reminderId: rec.targetId ?? "", title: rec.label, payload: body, createdAt: createdAt)
        case .deleteCalendarReminder:
            return .deleteCalendarReminder(id: uuid, reminderId: rec.targetId ?? "", title: rec.label ?? "", createdAt: createdAt)
        case .upsertSavedPlace:
            guard let body: UpsertSavedPlaceBody = decodeJSON(rec.payloadJson) else { return nil }
            return .upsertSavedPlace(id: uuid, localId: rec.localId, payload: body, createdAt: createdAt)
        case .deleteSavedPlace:
            return .deleteSavedPlace(id: uuid, placeId: rec.targetId ?? "", label: rec.label ?? "", createdAt: createdAt)
        }
    }

    fileprivate static func encodeJSON<T: Encodable>(_ value: T) -> String {
        guard let data = try? JSONEncoder().encode(value),
              let str = String(data: data, encoding: .utf8)
        else { return "{}" }
        return str
    }

    fileprivate static func decodeJSON<T: Decodable>(_ json: String?) -> T? {
        guard let json, let data = json.data(using: .utf8) else { return nil }
        return try? JSONDecoder().decode(T.self, from: data)
    }
}

/// Durable local SQLite queue for offline Quick Captures, chat drafts, calendar events/reminders,
/// and saved places, shared across macOS and iOS. Backed by Rust `OqOfflineQueue` (`rusqlite`).
@MainActor
@Observable
public final class OfflineActionQueue {
    public nonisolated static let localIdPrefix = "local-"

    public private(set) var items: [OfflineQueuedAction] = []
    public private(set) var isFlushing = false
    public private(set) var lastSyncedAt: Date?
    public private(set) var lastFlushError: String?

    @ObservationIgnored private let fileURL: URL
    @ObservationIgnored private let store: OqOfflineQueue

    public init(fileURL: URL) {
        self.fileURL = fileURL
        let opened = (try? OqOfflineQueue.open(path: fileURL.path))
            ?? (try! OqOfflineQueue.openInMemory())
        self.store = opened

        // Transparently migrate any legacy JSON queue file into SQLite on first launch.
        if opened.count() == 0,
           FileManager.default.fileExists(atPath: fileURL.path),
           let data = try? Data(contentsOf: fileURL),
           let legacy = try? JSONDecoder().decode([OfflineQueuedAction].self, from: data),
           !legacy.isEmpty {
            _ = try? opened.importRecords(records: legacy.map { $0.toRustRecord() })
            try? FileManager.default.removeItem(at: fileURL)
        }

        self.items = opened.list().compactMap(OfflineQueuedAction.fromRustRecord)
    }

    public var pendingCount: Int { items.count }

    public nonisolated static func isLocalId(_ id: String) -> Bool {
        oqIsLocalId(id: id)
    }

    /// Returns true when a failed API request represents transient offline/connectivity failure
    /// and should be safely queued for replay instead of failing permanently.
    public nonisolated static func shouldQueueOffline(for error: any Error) -> Bool {
        if let apiError = error as? APIError {
            switch apiError {
            case .unreachable, .timeout:
                return true
            case .http(let status, _):
                return status >= 0 && status <= Int(UInt16.max) && oqShouldQueueHttpStatus(status: UInt16(status))
            default:
                return false
            }
        }
        if let urlError = error as? URLError {
            switch urlError.code {
            case .notConnectedToInternet, .timedOut, .cannotFindHost, .cannotConnectToHost,
                 .networkConnectionLost, .dnsLookupFailed, .dataNotAllowed, .internationalRoamingOff:
                return true
            default:
                return false
            }
        }
        return false
    }

    // MARK: - Enqueue (Captures & Chat)

    @discardableResult
    public func enqueueQuickCapture(text: String, now: Date = Date()) -> OfflineQueuedAction? {
        guard let rec = (try? store.enqueueQuickCapture(
            id: UUID().uuidString,
            text: text,
            nowMs: Self.ms(now)
        )) ?? nil else { return nil }
        syncFromStore()
        return OfflineQueuedAction.fromRustRecord(rec)
    }

    @discardableResult
    public func enqueueChatDraft(chatId: String, body: String, now: Date = Date()) -> OfflineQueuedAction? {
        guard let rec = (try? store.enqueueChatDraft(
            id: UUID().uuidString,
            chatId: chatId,
            body: body,
            nowMs: Self.ms(now)
        )) ?? nil else { return nil }
        syncFromStore()
        return OfflineQueuedAction.fromRustRecord(rec)
    }

    // MARK: - Enqueue (Calendar Events)

    @discardableResult
    public func enqueueCreateCalendarEvent(
        _ payload: CreateCalendarEventBody,
        localId: String? = nil,
        now: Date = Date()
    ) -> OfflineQueuedAction {
        let assignedLocalId = localId ?? "\(Self.localIdPrefix)event-\(UUID().uuidString.lowercased())"
        let id = UUID()
        let fallback = OfflineQueuedAction.createCalendarEvent(
            id: id,
            localId: assignedLocalId,
            payload: payload,
            createdAt: now
        )
        guard let rec = try? store.enqueueCreateCalendarEvent(
            id: id.uuidString,
            localId: assignedLocalId,
            payloadJson: OfflineQueuedAction.encodeJSON(payload),
            nowMs: Self.ms(now)
        ) else { return fallback }
        syncFromStore()
        return OfflineQueuedAction.fromRustRecord(rec) ?? fallback
    }

    @discardableResult
    public func enqueueUpdateCalendarEvent(
        eventId: String,
        title: String? = nil,
        payload: UpdateCalendarEventBody,
        now: Date = Date()
    ) -> OfflineQueuedAction {
        let id = UUID()
        let fallback = OfflineQueuedAction.updateCalendarEvent(
            id: id,
            eventId: eventId,
            title: title,
            payload: payload,
            createdAt: now
        )
        guard let rec = try? store.enqueueUpdateCalendarEvent(
            id: id.uuidString,
            eventId: eventId,
            title: title,
            payloadJson: OfflineQueuedAction.encodeJSON(payload),
            nowMs: Self.ms(now)
        ) else { return fallback }
        syncFromStore()
        return OfflineQueuedAction.fromRustRecord(rec) ?? fallback
    }

    /// Queues deletion of a calendar event. If the event was created locally while offline and has
    /// not yet synced to the Mac, cancels its queued creation instead and returns `nil`.
    @discardableResult
    public func enqueueDeleteCalendarEvent(
        eventId: String,
        title: String,
        now: Date = Date()
    ) -> OfflineQueuedAction? {
        let rec = try? store.enqueueDeleteCalendarEvent(
            id: UUID().uuidString,
            eventId: eventId,
            title: title,
            nowMs: Self.ms(now)
        )
        syncFromStore()
        guard let unwrapped = rec ?? nil else { return nil }
        return OfflineQueuedAction.fromRustRecord(unwrapped)
    }

    // MARK: - Enqueue (Calendar Reminders)

    @discardableResult
    public func enqueueCreateCalendarReminder(
        _ payload: CreateCalendarReminderBody,
        localId: String? = nil,
        now: Date = Date()
    ) -> OfflineQueuedAction {
        let assignedLocalId = localId ?? "\(Self.localIdPrefix)reminder-\(UUID().uuidString.lowercased())"
        let id = UUID()
        let fallback = OfflineQueuedAction.createCalendarReminder(
            id: id,
            localId: assignedLocalId,
            payload: payload,
            createdAt: now
        )
        guard let rec = try? store.enqueueCreateCalendarReminder(
            id: id.uuidString,
            localId: assignedLocalId,
            payloadJson: OfflineQueuedAction.encodeJSON(payload),
            nowMs: Self.ms(now)
        ) else { return fallback }
        syncFromStore()
        return OfflineQueuedAction.fromRustRecord(rec) ?? fallback
    }

    @discardableResult
    public func enqueueUpdateCalendarReminder(
        reminderId: String,
        title: String? = nil,
        payload: UpdateCalendarReminderBody,
        now: Date = Date()
    ) -> OfflineQueuedAction {
        let id = UUID()
        let fallback = OfflineQueuedAction.updateCalendarReminder(
            id: id,
            reminderId: reminderId,
            title: title,
            payload: payload,
            createdAt: now
        )
        guard let rec = try? store.enqueueUpdateCalendarReminder(
            id: id.uuidString,
            reminderId: reminderId,
            title: title,
            payloadJson: OfflineQueuedAction.encodeJSON(payload),
            nowMs: Self.ms(now)
        ) else { return fallback }
        syncFromStore()
        return OfflineQueuedAction.fromRustRecord(rec) ?? fallback
    }

    @discardableResult
    public func enqueueDeleteCalendarReminder(
        reminderId: String,
        title: String,
        now: Date = Date()
    ) -> OfflineQueuedAction? {
        let rec = try? store.enqueueDeleteCalendarReminder(
            id: UUID().uuidString,
            reminderId: reminderId,
            title: title,
            nowMs: Self.ms(now)
        )
        syncFromStore()
        guard let unwrapped = rec ?? nil else { return nil }
        return OfflineQueuedAction.fromRustRecord(unwrapped)
    }

    // MARK: - Enqueue (Saved Places)

    @discardableResult
    public func enqueueUpsertSavedPlace(
        _ payload: UpsertSavedPlaceBody,
        localId: String? = nil,
        now: Date = Date()
    ) -> OfflineQueuedAction {
        let id = UUID()
        let assignedLocalId = localId ?? "\(Self.localIdPrefix)place-\(UUID().uuidString.lowercased())"
        let fallback = OfflineQueuedAction.upsertSavedPlace(
            id: id,
            localId: payload.id == nil ? assignedLocalId : nil,
            payload: payload,
            createdAt: now
        )
        guard let rec = try? store.enqueueUpsertSavedPlace(
            id: id.uuidString,
            localId: assignedLocalId,
            payloadJson: OfflineQueuedAction.encodeJSON(payload),
            nowMs: Self.ms(now)
        ) else { return fallback }
        syncFromStore()
        return OfflineQueuedAction.fromRustRecord(rec) ?? fallback
    }

    @discardableResult
    public func enqueueDeleteSavedPlace(
        placeId: String,
        label: String,
        now: Date = Date()
    ) -> OfflineQueuedAction? {
        let rec = try? store.enqueueDeleteSavedPlace(
            id: UUID().uuidString,
            placeId: placeId,
            label: label,
            nowMs: Self.ms(now)
        )
        syncFromStore()
        guard let unwrapped = rec ?? nil else { return nil }
        return OfflineQueuedAction.fromRustRecord(unwrapped)
    }

    // MARK: - Management

    public func remove(id: UUID) {
        _ = try? store.remove(id: id.uuidString)
        syncFromStore()
    }

    public func clearAll() {
        _ = try? store.clear()
        items.removeAll()
        lastFlushError = nil
        try? FileManager.default.removeItem(at: fileURL)
    }

    // MARK: - Flush / Sync

    /// Replays queued actions FIFO against `client`. Stops early on transient connectivity errors
    /// (`.unreachable` / `.timeout` / `.unauthorized` / 5xx) so remaining items stay safely queued
    /// for the next reconnect. Remaps local IDs to server-assigned UUIDs on create so subsequent
    /// queued updates or deletes target the real record even if interrupted mid-flush.
    @discardableResult
    public func flush(using client: APIClient) async -> Int {
        guard !isFlushing, !items.isEmpty else { return 0 }
        isFlushing = true
        lastFlushError = nil
        defer { isFlushing = false }

        var sent = 0
        var resolvedIds: [String: String] = [:]

        while let next = items.first {
            _ = try? store.markFlushing(id: next.id.uuidString)
            do {
                switch next {
                case .quickCapture(_, let text, _):
                    switch Capture.buildCaptureRequest(CaptureInput(kind: .note, text: text)) {
                    case .success(let call):
                        _ = try await client.send(call)
                    case .failure:
                        break
                    }
                case .chatDraft(_, let chatId, let body, _):
                    let payload = try JSONEncoder().encode(API.NewChatMessage(body: body))
                    _ = try await client.request("POST", "/api/v1/chats/\(APIPath.escape(chatId))/messages", body: payload)
                case .createCalendarEvent(_, let localId, let payload, _):
                    let created = try await client.send(CalendarAPI.createEvent(body: payload))
                    resolvedIds[localId] = created.id
                    _ = try? store.rewriteLocalId(localId: localId, serverId: created.id)
                case .updateCalendarEvent(_, let eventId, _, let payload, _):
                    let targetId = resolvedIds[eventId] ?? eventId
                    if !Self.isLocalId(targetId) {
                        _ = try await client.send(CalendarAPI.updateEvent(id: targetId, body: payload))
                    }
                case .deleteCalendarEvent(_, let eventId, _, _):
                    let targetId = resolvedIds[eventId] ?? eventId
                    if !Self.isLocalId(targetId) {
                        _ = try await client.send(CalendarAPI.deleteEvent(id: targetId))
                    }
                case .createCalendarReminder(_, let localId, let payload, _):
                    let created = try await client.send(CalendarAPI.createReminder(body: payload))
                    resolvedIds[localId] = created.id
                    _ = try? store.rewriteLocalId(localId: localId, serverId: created.id)
                case .updateCalendarReminder(_, let reminderId, _, let payload, _):
                    let targetId = resolvedIds[reminderId] ?? reminderId
                    if !Self.isLocalId(targetId) {
                        _ = try await client.send(CalendarAPI.updateReminder(id: targetId, body: payload))
                    }
                case .deleteCalendarReminder(_, let reminderId, _, _):
                    let targetId = resolvedIds[reminderId] ?? reminderId
                    if !Self.isLocalId(targetId) {
                        _ = try await client.send(CalendarAPI.deleteReminder(id: targetId))
                    }
                case .upsertSavedPlace(_, let localId, var payload, _):
                    if let pid = payload.id, let mapped = resolvedIds[pid] {
                        payload.id = mapped
                    } else if let pid = payload.id, Self.isLocalId(pid) {
                        payload.id = nil
                    }
                    let saved = try await client.send(CalendarAPI.upsertPlace(payload))
                    if let localId {
                        resolvedIds[localId] = saved.id
                        _ = try? store.rewriteLocalId(localId: localId, serverId: saved.id)
                    }
                case .deleteSavedPlace(_, let placeId, _, _):
                    let targetId = resolvedIds[placeId] ?? placeId
                    if !Self.isLocalId(targetId) {
                        _ = try await client.send(CalendarAPI.deletePlace(id: targetId))
                    }
                }
                _ = try? store.popFront()
                sent += 1
                lastSyncedAt = Date()
                syncFromStore()
            } catch let error as APIError {
                switch error {
                case .unreachable, .timeout, .unauthorized:
                    lastFlushError = error.userMessage
                    _ = try? store.markRetry(id: next.id.uuidString, errorMessage: error.userMessage)
                    return sent
                case .http(let status, _) where status >= 0 && status <= Int(UInt16.max):
                    switch oqClassifyHttpFlushError(status: UInt16(status)) {
                    case .retryLater:
                        lastFlushError = error.userMessage
                        _ = try? store.markRetry(id: next.id.uuidString, errorMessage: error.userMessage)
                        return sent
                    case .dropPermanent:
                        // Permanent 4xx/validation error (e.g. 404 already deleted on Mac): drop so later items still flush.
                        lastFlushError = error.userMessage
                        _ = try? store.popFront()
                        syncFromStore()
                    }
                default:
                    lastFlushError = error.userMessage
                    _ = try? store.popFront()
                    syncFromStore()
                }
            } catch {
                lastFlushError = error.localizedDescription
                _ = try? store.markRetry(id: next.id.uuidString, errorMessage: error.localizedDescription)
                return sent
            }
        }
        return sent
    }

    // MARK: - Helpers

    private func syncFromStore() {
        items = store.list().compactMap(OfflineQueuedAction.fromRustRecord)
    }

    private static func ms(_ date: Date) -> Int64 {
        Int64((date.timeIntervalSince1970 * 1000.0).rounded())
    }
}
