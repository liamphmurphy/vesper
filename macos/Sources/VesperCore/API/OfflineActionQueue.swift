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
        case .capture: "Quick Captures"
        case .chat: "Chat Drafts"
        case .calendar: "Calendar & Reminders"
        case .places: "Saved Places"
        }
    }
}

/// A user-authored action queued while offline to replay automatically once an `APIClient` reconnects.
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
        case .quickCapture(let id, _, _), .chatDraft(let id, _, _, _),
             .createCalendarEvent(let id, _, _, _), .updateCalendarEvent(let id, _, _, _, _),
             .deleteCalendarEvent(let id, _, _, _), .createCalendarReminder(let id, _, _, _),
             .updateCalendarReminder(let id, _, _, _, _), .deleteCalendarReminder(let id, _, _, _),
             .upsertSavedPlace(let id, _, _, _), .deleteSavedPlace(let id, _, _, _):
            return id
        }
    }

    public var createdAt: Date {
        switch self {
        case .quickCapture(_, _, let at), .chatDraft(_, _, _, let at),
             .createCalendarEvent(_, _, _, let at), .updateCalendarEvent(_, _, _, _, let at),
             .deleteCalendarEvent(_, _, _, let at), .createCalendarReminder(_, _, _, let at),
             .updateCalendarReminder(_, _, _, _, let at), .deleteCalendarReminder(_, _, _, let at),
             .upsertSavedPlace(_, _, _, let at), .deleteSavedPlace(_, _, _, let at):
            return at
        }
    }

    public var category: OfflineActionCategory {
        switch self {
        case .quickCapture: .capture
        case .chatDraft: .chat
        case .createCalendarEvent, .updateCalendarEvent, .deleteCalendarEvent,
             .createCalendarReminder, .updateCalendarReminder, .deleteCalendarReminder: .calendar
        case .upsertSavedPlace, .deleteSavedPlace: .places
        }
    }

    public var kindLabel: String { oqActionKindLabel(record: toRustRecord()) }
    public var systemImage: String { oqActionSystemImage(kind: toRustRecord().kind) }
    public var summary: String { oqActionSummary(record: toRustRecord()) }

    fileprivate func toRustRecord() -> OqActionRecord {
        let ts = Int64((createdAt.timeIntervalSince1970 * 1000.0).rounded())
        let make = { (kind: OqActionKind, targetId: String?, localId: String?, label: String?, text: String?, payload: String?) in
            OqActionRecord(
                id: self.id.uuidString, kind: kind, category: self.category,
                targetId: targetId, localId: localId, label: label, text: text,
                payloadJson: payload, createdAtMs: ts, retryCount: 0, status: .pending, lastError: nil
            )
        }
        switch self {
        case .quickCapture(_, let text, _): return make(.quickCapture, nil, nil, nil, text, nil)
        case .chatDraft(_, let chatId, let body, _): return make(.chatDraft, chatId, nil, nil, body, nil)
        case .createCalendarEvent(_, let localId, let p, _): return make(.createCalendarEvent, nil, localId, nil, nil, Self.encodeJSON(p))
        case .updateCalendarEvent(_, let eid, let title, let p, _): return make(.updateCalendarEvent, eid, nil, title, nil, Self.encodeJSON(p))
        case .deleteCalendarEvent(_, let eid, let title, _): return make(.deleteCalendarEvent, eid, nil, title, nil, nil)
        case .createCalendarReminder(_, let localId, let p, _): return make(.createCalendarReminder, nil, localId, nil, nil, Self.encodeJSON(p))
        case .updateCalendarReminder(_, let rid, let title, let p, _): return make(.updateCalendarReminder, rid, nil, title, nil, Self.encodeJSON(p))
        case .deleteCalendarReminder(_, let rid, let title, _): return make(.deleteCalendarReminder, rid, nil, title, nil, nil)
        case .upsertSavedPlace(_, let localId, let p, _): return make(.upsertSavedPlace, p.id, localId, nil, nil, Self.encodeJSON(p))
        case .deleteSavedPlace(_, let pid, let label, _): return make(.deleteSavedPlace, pid, nil, label, nil, nil)
        }
    }

    fileprivate static func fromRustRecord(_ rec: OqActionRecord) -> OfflineQueuedAction? {
        let uuid = UUID(uuidString: rec.id) ?? UUID()
        let at = Date(timeIntervalSince1970: Double(rec.createdAtMs) / 1000.0)
        switch rec.kind {
        case .quickCapture:
            return .quickCapture(id: uuid, text: rec.text ?? "", createdAt: at)
        case .chatDraft:
            return .chatDraft(id: uuid, chatId: rec.targetId ?? "", body: rec.text ?? "", createdAt: at)
        case .createCalendarEvent:
            return decodeJSON(rec.payloadJson).map { .createCalendarEvent(id: uuid, localId: rec.localId ?? "", payload: $0, createdAt: at) }
        case .updateCalendarEvent:
            return decodeJSON(rec.payloadJson).map { .updateCalendarEvent(id: uuid, eventId: rec.targetId ?? "", title: rec.label, payload: $0, createdAt: at) }
        case .deleteCalendarEvent:
            return .deleteCalendarEvent(id: uuid, eventId: rec.targetId ?? "", title: rec.label ?? "", createdAt: at)
        case .createCalendarReminder:
            return decodeJSON(rec.payloadJson).map { .createCalendarReminder(id: uuid, localId: rec.localId ?? "", payload: $0, createdAt: at) }
        case .updateCalendarReminder:
            return decodeJSON(rec.payloadJson).map { .updateCalendarReminder(id: uuid, reminderId: rec.targetId ?? "", title: rec.label, payload: $0, createdAt: at) }
        case .deleteCalendarReminder:
            return .deleteCalendarReminder(id: uuid, reminderId: rec.targetId ?? "", title: rec.label ?? "", createdAt: at)
        case .upsertSavedPlace:
            return decodeJSON(rec.payloadJson).map { .upsertSavedPlace(id: uuid, localId: rec.localId, payload: $0, createdAt: at) }
        case .deleteSavedPlace:
            return .deleteSavedPlace(id: uuid, placeId: rec.targetId ?? "", label: rec.label ?? "", createdAt: at)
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

/// Durable local SQLite queue backed by Rust `OqOfflineQueue` (`rusqlite`) with Rust-planned
/// HTTP FIFO replay (`oqBuildReplayRequest` / `oqExtractCreatedId`).
@MainActor
@Observable
public final class OfflineActionQueue {
    public nonisolated static let localIdPrefix = "local-"

    public private(set) var items: [OfflineQueuedAction] = []
    public private(set) var isFlushing = false
    public private(set) var lastSyncedAt: Date?
    public private(set) var lastFlushError: String?

    @ObservationIgnored private let legacyFileURL: URL?
    @ObservationIgnored private let store: OqOfflineQueue

    public convenience init(fileURL: URL) {
        let opened = (try? OqOfflineQueue.open(path: fileURL.path)) ?? (try! OqOfflineQueue.openInMemory())
        self.init(store: opened, legacyFileURL: fileURL)
    }

    init(store: OqOfflineQueue, legacyFileURL: URL?) {
        self.store = store
        self.legacyFileURL = legacyFileURL
        // Migrate any legacy JSON queue file into SQLite on first launch.
        if store.count() == 0,
           let url = legacyFileURL,
           FileManager.default.fileExists(atPath: url.path),
           let data = try? Data(contentsOf: url),
           let legacy = try? JSONDecoder().decode([OfflineQueuedAction].self, from: data),
           !legacy.isEmpty {
            _ = try? store.importRecords(records: legacy.map { $0.toRustRecord() })
            try? FileManager.default.removeItem(at: url)
        }
        syncFromStore()
    }

    public var pendingCount: Int { items.count }

    public nonisolated static func isLocalId(_ id: String) -> Bool { oqIsLocalId(id: id) }

    public nonisolated static func shouldQueueOffline(for error: any Error) -> Bool {
        if let apiError = error as? APIError {
            switch apiError {
            case .unreachable, .timeout: return true
            case .http(let status, _):
                return status >= 0 && status <= Int(UInt16.max) && oqShouldQueueHttpStatus(status: UInt16(status))
            default: return false
            }
        }
        if let urlError = error as? URLError {
            switch urlError.code {
            case .notConnectedToInternet, .timedOut, .cannotFindHost, .cannotConnectToHost,
                 .networkConnectionLost, .dnsLookupFailed, .dataNotAllowed, .internationalRoamingOff:
                return true
            default: return false
            }
        }
        return false
    }

    // MARK: - Enqueue

    @discardableResult
    public func enqueueQuickCapture(text: String, now: Date = Date()) -> OfflineQueuedAction? {
        guard let rec = (try? store.enqueueQuickCapture(id: UUID().uuidString, text: text, nowMs: Self.ms(now))) ?? nil else { return nil }
        syncFromStore()
        return OfflineQueuedAction.fromRustRecord(rec)
    }

    @discardableResult
    public func enqueueChatDraft(chatId: String, body: String, now: Date = Date()) -> OfflineQueuedAction? {
        guard let rec = (try? store.enqueueChatDraft(id: UUID().uuidString, chatId: chatId, body: body, nowMs: Self.ms(now))) ?? nil else { return nil }
        syncFromStore()
        return OfflineQueuedAction.fromRustRecord(rec)
    }

    @discardableResult
    public func enqueueCreateCalendarEvent(_ payload: CreateCalendarEventBody, localId: String? = nil, now: Date = Date()) -> OfflineQueuedAction {
        let id = UUID()
        let lid = localId ?? "\(Self.localIdPrefix)event-\(UUID().uuidString.lowercased())"
        let fallback = OfflineQueuedAction.createCalendarEvent(id: id, localId: lid, payload: payload, createdAt: now)
        guard let rec = try? store.enqueueCreateCalendarEvent(id: id.uuidString, localId: lid, payloadJson: OfflineQueuedAction.encodeJSON(payload), nowMs: Self.ms(now)) else { return fallback }
        syncFromStore()
        return OfflineQueuedAction.fromRustRecord(rec) ?? fallback
    }

    @discardableResult
    public func enqueueUpdateCalendarEvent(eventId: String, title: String? = nil, payload: UpdateCalendarEventBody, now: Date = Date()) -> OfflineQueuedAction {
        let id = UUID()
        let fallback = OfflineQueuedAction.updateCalendarEvent(id: id, eventId: eventId, title: title, payload: payload, createdAt: now)
        guard let rec = try? store.enqueueUpdateCalendarEvent(id: id.uuidString, eventId: eventId, title: title, payloadJson: OfflineQueuedAction.encodeJSON(payload), nowMs: Self.ms(now)) else { return fallback }
        syncFromStore()
        return OfflineQueuedAction.fromRustRecord(rec) ?? fallback
    }

    @discardableResult
    public func enqueueDeleteCalendarEvent(eventId: String, title: String, now: Date = Date()) -> OfflineQueuedAction? {
        let rec = try? store.enqueueDeleteCalendarEvent(id: UUID().uuidString, eventId: eventId, title: title, nowMs: Self.ms(now))
        syncFromStore()
        return (rec ?? nil).flatMap(OfflineQueuedAction.fromRustRecord)
    }

    @discardableResult
    public func enqueueCreateCalendarReminder(_ payload: CreateCalendarReminderBody, localId: String? = nil, now: Date = Date()) -> OfflineQueuedAction {
        let id = UUID()
        let lid = localId ?? "\(Self.localIdPrefix)reminder-\(UUID().uuidString.lowercased())"
        let fallback = OfflineQueuedAction.createCalendarReminder(id: id, localId: lid, payload: payload, createdAt: now)
        guard let rec = try? store.enqueueCreateCalendarReminder(id: id.uuidString, localId: lid, payloadJson: OfflineQueuedAction.encodeJSON(payload), nowMs: Self.ms(now)) else { return fallback }
        syncFromStore()
        return OfflineQueuedAction.fromRustRecord(rec) ?? fallback
    }

    @discardableResult
    public func enqueueUpdateCalendarReminder(reminderId: String, title: String? = nil, payload: UpdateCalendarReminderBody, now: Date = Date()) -> OfflineQueuedAction {
        let id = UUID()
        let fallback = OfflineQueuedAction.updateCalendarReminder(id: id, reminderId: reminderId, title: title, payload: payload, createdAt: now)
        guard let rec = try? store.enqueueUpdateCalendarReminder(id: id.uuidString, reminderId: reminderId, title: title, payloadJson: OfflineQueuedAction.encodeJSON(payload), nowMs: Self.ms(now)) else { return fallback }
        syncFromStore()
        return OfflineQueuedAction.fromRustRecord(rec) ?? fallback
    }

    @discardableResult
    public func enqueueDeleteCalendarReminder(reminderId: String, title: String, now: Date = Date()) -> OfflineQueuedAction? {
        let rec = try? store.enqueueDeleteCalendarReminder(id: UUID().uuidString, reminderId: reminderId, title: title, nowMs: Self.ms(now))
        syncFromStore()
        return (rec ?? nil).flatMap(OfflineQueuedAction.fromRustRecord)
    }

    @discardableResult
    public func enqueueUpsertSavedPlace(_ payload: UpsertSavedPlaceBody, localId: String? = nil, now: Date = Date()) -> OfflineQueuedAction {
        let id = UUID()
        let lid = localId ?? "\(Self.localIdPrefix)place-\(UUID().uuidString.lowercased())"
        let fallback = OfflineQueuedAction.upsertSavedPlace(id: id, localId: payload.id == nil ? lid : nil, payload: payload, createdAt: now)
        guard let rec = try? store.enqueueUpsertSavedPlace(id: id.uuidString, localId: lid, payloadJson: OfflineQueuedAction.encodeJSON(payload), nowMs: Self.ms(now)) else { return fallback }
        syncFromStore()
        return OfflineQueuedAction.fromRustRecord(rec) ?? fallback
    }

    @discardableResult
    public func enqueueDeleteSavedPlace(placeId: String, label: String, now: Date = Date()) -> OfflineQueuedAction? {
        let rec = try? store.enqueueDeleteSavedPlace(id: UUID().uuidString, placeId: placeId, label: label, nowMs: Self.ms(now))
        syncFromStore()
        return (rec ?? nil).flatMap(OfflineQueuedAction.fromRustRecord)
    }

    // MARK: - Management & Rust-Planned FIFO Replay

    public func remove(id: UUID) {
        _ = try? store.remove(id: id.uuidString)
        syncFromStore()
    }

    public func clearAll() {
        _ = try? store.clear()
        items.removeAll()
        lastFlushError = nil
        if let legacyFileURL { try? FileManager.default.removeItem(at: legacyFileURL) }
    }

    /// Replays queued actions FIFO against `client` using Rust's `oqBuildReplayRequest` planner.
    @discardableResult
    public func flush(using client: APIClient) async -> Int {
        guard !isFlushing, !items.isEmpty else { return 0 }
        isFlushing = true
        lastFlushError = nil
        defer { isFlushing = false }

        var sent = 0
        while let head = store.peek() {
            _ = try? store.markFlushing(id: head.id)
            let planned = oqBuildReplayRequest(record: head)
            do {
                if !planned.skip {
                    let body = planned.bodyJson.map { Data($0.utf8) }
                    let responseData = try await client.request(planned.method, planned.path, body: body)
                    if let localId = planned.localId, !localId.isEmpty,
                       let serverId = oqExtractCreatedId(responseBody: responseData) {
                        _ = try? store.rewriteLocalId(localId: localId, serverId: serverId)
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
                    _ = try? store.markRetry(id: head.id, errorMessage: error.userMessage)
                    return sent
                case .http(let status, _) where status >= 0 && status <= Int(UInt16.max):
                    lastFlushError = error.userMessage
                    switch oqClassifyHttpFlushError(status: UInt16(status)) {
                    case .retryLater:
                        _ = try? store.markRetry(id: head.id, errorMessage: error.userMessage)
                        return sent
                    case .dropPermanent:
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
                _ = try? store.markRetry(id: head.id, errorMessage: error.localizedDescription)
                return sent
            }
        }
        return sent
    }

    private func syncFromStore() {
        items = store.list().compactMap(OfflineQueuedAction.fromRustRecord)
    }

    private static func ms(_ date: Date) -> Int64 {
        Int64((date.timeIntervalSince1970 * 1000.0).rounded())
    }
}
