import Foundation
import Observation

/// Logical grouping of queued offline actions for UI inspection and filtering.
public enum OfflineActionCategory: String, Codable, Sendable, Equatable, CaseIterable {
    case capture
    case chat
    case calendar
    case places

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
        switch self {
        case .quickCapture: return "Quick Capture"
        case .chatDraft: return "Chat Draft"
        case .createCalendarEvent: return "New Event"
        case .updateCalendarEvent: return "Update Event"
        case .deleteCalendarEvent: return "Delete Event"
        case .createCalendarReminder: return "New Reminder"
        case .updateCalendarReminder: return "Update Reminder"
        case .deleteCalendarReminder: return "Delete Reminder"
        case .upsertSavedPlace(_, let localId, let payload, _):
            return (payload.id == nil || localId != nil) ? "New Saved Place" : "Update Saved Place"
        case .deleteSavedPlace: return "Delete Saved Place"
        }
    }

    public var systemImage: String {
        switch self {
        case .quickCapture: return "plus.square.on.square"
        case .chatDraft: return "bubble.left"
        case .createCalendarEvent: return "calendar.badge.plus"
        case .updateCalendarEvent: return "calendar.badge.clock"
        case .deleteCalendarEvent: return "calendar.badge.minus"
        case .createCalendarReminder: return "checklist"
        case .updateCalendarReminder: return "checkmark.circle"
        case .deleteCalendarReminder: return "trash"
        case .upsertSavedPlace: return "mappin.and.ellipse"
        case .deleteSavedPlace: return "mappin.slash"
        }
    }

    public var summary: String {
        switch self {
        case .quickCapture(_, let text, _):
            return String(text.trimmingCharacters(in: .whitespacesAndNewlines).prefix(80))
        case .chatDraft(_, _, let body, _):
            return String(body.trimmingCharacters(in: .whitespacesAndNewlines).prefix(80))
        case .createCalendarEvent(_, _, let payload, _):
            let t = payload.title.trimmingCharacters(in: .whitespacesAndNewlines)
            return t.isEmpty ? "Untitled event" : String(t.prefix(80))
        case .updateCalendarEvent(_, _, let title, let payload, _):
            let t = (payload.title ?? title ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
            return t.isEmpty ? "Calendar event edit" : String(t.prefix(80))
        case .deleteCalendarEvent(_, _, let title, _):
            let t = title.trimmingCharacters(in: .whitespacesAndNewlines)
            return t.isEmpty ? "Calendar event" : String(t.prefix(80))
        case .createCalendarReminder(_, _, let payload, _):
            let t = payload.title.trimmingCharacters(in: .whitespacesAndNewlines)
            return t.isEmpty ? "Untitled reminder" : String(t.prefix(80))
        case .updateCalendarReminder(_, _, let title, let payload, _):
            let t = (payload.title ?? title ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
            if let completed = payload.completed {
                let prefix = completed ? "Complete: " : "Reopen: "
                return String((prefix + (t.isEmpty ? "Reminder" : t)).prefix(80))
            }
            return t.isEmpty ? "Reminder edit" : String(t.prefix(80))
        case .deleteCalendarReminder(_, _, let title, _):
            let t = title.trimmingCharacters(in: .whitespacesAndNewlines)
            return t.isEmpty ? "Reminder" : String(t.prefix(80))
        case .upsertSavedPlace(_, _, let payload, _):
            let l = payload.label.trimmingCharacters(in: .whitespacesAndNewlines)
            return l.isEmpty ? "Saved place" : String(l.prefix(80))
        case .deleteSavedPlace(_, _, let label, _):
            let l = label.trimmingCharacters(in: .whitespacesAndNewlines)
            return l.isEmpty ? "Saved place" : String(l.prefix(80))
        }
    }
}

/// Durable local queue for offline Quick Captures, chat drafts, calendar events/reminders, and saved places,
/// shared across macOS and iOS.
@MainActor
@Observable
public final class OfflineActionQueue {
    public nonisolated static let localIdPrefix = "local-"

    public private(set) var items: [OfflineQueuedAction] = []
    public private(set) var isFlushing = false
    public private(set) var lastSyncedAt: Date?
    public private(set) var lastFlushError: String?

    @ObservationIgnored private let fileURL: URL

    public init(fileURL: URL) {
        self.fileURL = fileURL
        self.items = Self.loadFromDisk(fileURL)
    }

    public var pendingCount: Int { items.count }

    public nonisolated static func isLocalId(_ id: String) -> Bool {
        id.hasPrefix(localIdPrefix)
    }

    /// Returns true when a failed API request represents transient offline/connectivity failure
    /// and should be safely queued for replay instead of failing permanently.
    public nonisolated static func shouldQueueOffline(for error: any Error) -> Bool {
        if let apiError = error as? APIError {
            switch apiError {
            case .unreachable, .timeout:
                return true
            case .http(let status, _) where status >= 500 || status == 429:
                return true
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
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        let action = OfflineQueuedAction.quickCapture(id: UUID(), text: trimmed, createdAt: now)
        items.append(action)
        persist()
        return action
    }

    @discardableResult
    public func enqueueChatDraft(chatId: String, body: String, now: Date = Date()) -> OfflineQueuedAction? {
        let trimmed = body.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !chatId.isEmpty, !trimmed.isEmpty else { return nil }
        let action = OfflineQueuedAction.chatDraft(id: UUID(), chatId: chatId, body: trimmed, createdAt: now)
        items.append(action)
        persist()
        return action
    }

    // MARK: - Enqueue (Calendar Events)

    @discardableResult
    public func enqueueCreateCalendarEvent(
        _ payload: CreateCalendarEventBody,
        localId: String? = nil,
        now: Date = Date()
    ) -> OfflineQueuedAction {
        let assignedLocalId = localId ?? "\(Self.localIdPrefix)event-\(UUID().uuidString.lowercased())"
        let action = OfflineQueuedAction.createCalendarEvent(
            id: UUID(),
            localId: assignedLocalId,
            payload: payload,
            createdAt: now
        )
        items.append(action)
        persist()
        return action
    }

    @discardableResult
    public func enqueueUpdateCalendarEvent(
        eventId: String,
        title: String? = nil,
        payload: UpdateCalendarEventBody,
        now: Date = Date()
    ) -> OfflineQueuedAction {
        if let idx = items.firstIndex(where: {
            if case .createCalendarEvent(_, let localId, _, _) = $0 { return localId == eventId }
            return false
        }), case .createCalendarEvent(let existingId, let localId, var createBody, let createdAt) = items[idx] {
            Self.mergeEventUpdate(payload, into: &createBody)
            let updated = OfflineQueuedAction.createCalendarEvent(
                id: existingId,
                localId: localId,
                payload: createBody,
                createdAt: createdAt
            )
            items[idx] = updated
            persist()
            return updated
        }

        if let idx = items.firstIndex(where: {
            if case .updateCalendarEvent(_, let targetId, _, _, _) = $0 { return targetId == eventId }
            return false
        }), case .updateCalendarEvent(let existingId, let targetId, let existingTitle, var mergedBody, let createdAt) = items[idx] {
            Self.mergeEventUpdate(payload, into: &mergedBody)
            let updated = OfflineQueuedAction.updateCalendarEvent(
                id: existingId,
                eventId: targetId,
                title: payload.title ?? title ?? existingTitle,
                payload: mergedBody,
                createdAt: createdAt
            )
            items[idx] = updated
            persist()
            return updated
        }

        let action = OfflineQueuedAction.updateCalendarEvent(
            id: UUID(),
            eventId: eventId,
            title: title,
            payload: payload,
            createdAt: now
        )
        items.append(action)
        persist()
        return action
    }

    /// Queues deletion of a calendar event. If the event was created locally while offline and has
    /// not yet synced to the Mac, cancels its queued creation instead and returns `nil`.
    @discardableResult
    public func enqueueDeleteCalendarEvent(
        eventId: String,
        title: String,
        now: Date = Date()
    ) -> OfflineQueuedAction? {
        var cancelledLocalCreate = false
        items.removeAll { action in
            switch action {
            case .createCalendarEvent(_, let localId, _, _) where localId == eventId:
                cancelledLocalCreate = true
                return true
            case .updateCalendarEvent(_, let targetId, _, _, _) where targetId == eventId:
                return true
            default:
                return false
            }
        }
        if cancelledLocalCreate || Self.isLocalId(eventId) {
            persist()
            return nil
        }
        if let existing = items.first(where: {
            if case .deleteCalendarEvent(_, let targetId, _, _) = $0 { return targetId == eventId }
            return false
        }) {
            persist()
            return existing
        }
        let action = OfflineQueuedAction.deleteCalendarEvent(
            id: UUID(),
            eventId: eventId,
            title: title,
            createdAt: now
        )
        items.append(action)
        persist()
        return action
    }

    // MARK: - Enqueue (Calendar Reminders)

    @discardableResult
    public func enqueueCreateCalendarReminder(
        _ payload: CreateCalendarReminderBody,
        localId: String? = nil,
        now: Date = Date()
    ) -> OfflineQueuedAction {
        let assignedLocalId = localId ?? "\(Self.localIdPrefix)reminder-\(UUID().uuidString.lowercased())"
        let action = OfflineQueuedAction.createCalendarReminder(
            id: UUID(),
            localId: assignedLocalId,
            payload: payload,
            createdAt: now
        )
        items.append(action)
        persist()
        return action
    }

    @discardableResult
    public func enqueueUpdateCalendarReminder(
        reminderId: String,
        title: String? = nil,
        payload: UpdateCalendarReminderBody,
        now: Date = Date()
    ) -> OfflineQueuedAction {
        if let idx = items.firstIndex(where: {
            if case .createCalendarReminder(_, let localId, _, _) = $0 { return localId == reminderId }
            return false
        }), case .createCalendarReminder(let existingId, let localId, var createBody, let createdAt) = items[idx] {
            Self.mergeReminderUpdate(payload, into: &createBody)
            let updated = OfflineQueuedAction.createCalendarReminder(
                id: existingId,
                localId: localId,
                payload: createBody,
                createdAt: createdAt
            )
            items[idx] = updated
            persist()
            return updated
        }

        if let idx = items.firstIndex(where: {
            if case .updateCalendarReminder(_, let targetId, _, _, _) = $0 { return targetId == reminderId }
            return false
        }), case .updateCalendarReminder(let existingId, let targetId, let existingTitle, var mergedBody, let createdAt) = items[idx] {
            Self.mergeReminderUpdate(payload, into: &mergedBody)
            let updated = OfflineQueuedAction.updateCalendarReminder(
                id: existingId,
                reminderId: targetId,
                title: payload.title ?? title ?? existingTitle,
                payload: mergedBody,
                createdAt: createdAt
            )
            items[idx] = updated
            persist()
            return updated
        }

        let action = OfflineQueuedAction.updateCalendarReminder(
            id: UUID(),
            reminderId: reminderId,
            title: title,
            payload: payload,
            createdAt: now
        )
        items.append(action)
        persist()
        return action
    }

    @discardableResult
    public func enqueueDeleteCalendarReminder(
        reminderId: String,
        title: String,
        now: Date = Date()
    ) -> OfflineQueuedAction? {
        var cancelledLocalCreate = false
        items.removeAll { action in
            switch action {
            case .createCalendarReminder(_, let localId, _, _) where localId == reminderId:
                cancelledLocalCreate = true
                return true
            case .updateCalendarReminder(_, let targetId, _, _, _) where targetId == reminderId:
                return true
            default:
                return false
            }
        }
        if cancelledLocalCreate || Self.isLocalId(reminderId) {
            persist()
            return nil
        }
        if let existing = items.first(where: {
            if case .deleteCalendarReminder(_, let targetId, _, _) = $0 { return targetId == reminderId }
            return false
        }) {
            persist()
            return existing
        }
        let action = OfflineQueuedAction.deleteCalendarReminder(
            id: UUID(),
            reminderId: reminderId,
            title: title,
            createdAt: now
        )
        items.append(action)
        persist()
        return action
    }

    // MARK: - Enqueue (Saved Places)

    @discardableResult
    public func enqueueUpsertSavedPlace(
        _ payload: UpsertSavedPlaceBody,
        localId: String? = nil,
        now: Date = Date()
    ) -> OfflineQueuedAction {
        var sanitized = payload
        // Editing a locally-created place coalesces into its original unsent upsert.
        if let pid = payload.id, Self.isLocalId(pid) {
            sanitized.id = nil
            if let idx = items.firstIndex(where: {
                if case .upsertSavedPlace(_, let existingLocalId, _, _) = $0 { return existingLocalId == pid }
                return false
            }), case .upsertSavedPlace(let existingId, let existingLocalId, _, let createdAt) = items[idx] {
                let updated = OfflineQueuedAction.upsertSavedPlace(
                    id: existingId,
                    localId: existingLocalId,
                    payload: sanitized,
                    createdAt: createdAt
                )
                items[idx] = updated
                persist()
                return updated
            }
            let action = OfflineQueuedAction.upsertSavedPlace(
                id: UUID(),
                localId: pid,
                payload: sanitized,
                createdAt: now
            )
            items.append(action)
            persist()
            return action
        }

        // Updating an existing server place coalesces into any queued upsert for the same ID.
        if let serverId = sanitized.id, !serverId.isEmpty {
            if let idx = items.firstIndex(where: {
                if case .upsertSavedPlace(_, _, let existingPayload, _) = $0 { return existingPayload.id == serverId }
                return false
            }), case .upsertSavedPlace(let existingId, _, _, let createdAt) = items[idx] {
                let updated = OfflineQueuedAction.upsertSavedPlace(
                    id: existingId,
                    localId: nil,
                    payload: sanitized,
                    createdAt: createdAt
                )
                items[idx] = updated
                persist()
                return updated
            }
            let action = OfflineQueuedAction.upsertSavedPlace(
                id: UUID(),
                localId: nil,
                payload: sanitized,
                createdAt: now
            )
            items.append(action)
            persist()
            return action
        }

        let assignedLocalId = localId ?? "\(Self.localIdPrefix)place-\(UUID().uuidString.lowercased())"
        let action = OfflineQueuedAction.upsertSavedPlace(
            id: UUID(),
            localId: assignedLocalId,
            payload: sanitized,
            createdAt: now
        )
        items.append(action)
        persist()
        return action
    }

    @discardableResult
    public func enqueueDeleteSavedPlace(
        placeId: String,
        label: String,
        now: Date = Date()
    ) -> OfflineQueuedAction? {
        var cancelledLocalCreate = false
        items.removeAll { action in
            switch action {
            case .upsertSavedPlace(_, let localId, let payload, _):
                if localId == placeId {
                    cancelledLocalCreate = true
                    return true
                }
                if payload.id == placeId {
                    return true
                }
                return false
            default:
                return false
            }
        }
        if cancelledLocalCreate || Self.isLocalId(placeId) {
            persist()
            return nil
        }
        if let existing = items.first(where: {
            if case .deleteSavedPlace(_, let targetId, _, _) = $0 { return targetId == placeId }
            return false
        }) {
            persist()
            return existing
        }
        let action = OfflineQueuedAction.deleteSavedPlace(
            id: UUID(),
            placeId: placeId,
            label: label,
            createdAt: now
        )
        items.append(action)
        persist()
        return action
    }

    // MARK: - Management

    public func remove(id: UUID) {
        items.removeAll { $0.id == id }
        persist()
    }

    public func clearAll() {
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
                    rewriteLocalId(localId, to: created.id)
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
                    rewriteLocalId(localId, to: created.id)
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
                        rewriteLocalId(localId, to: saved.id)
                    }
                case .deleteSavedPlace(_, let placeId, _, _):
                    let targetId = resolvedIds[placeId] ?? placeId
                    if !Self.isLocalId(targetId) {
                        _ = try await client.send(CalendarAPI.deletePlace(id: targetId))
                    }
                }
                items.removeFirst()
                sent += 1
                lastSyncedAt = Date()
                persist()
            } catch let error as APIError {
                switch error {
                case .unreachable, .timeout, .unauthorized:
                    lastFlushError = error.userMessage
                    return sent
                case .http(let status, _) where status >= 500 || status == 429:
                    lastFlushError = error.userMessage
                    return sent
                default:
                    // Permanent 4xx/validation error (e.g. 404 already deleted on Mac): drop so later items still flush.
                    lastFlushError = error.userMessage
                    items.removeFirst()
                    persist()
                }
            } catch {
                lastFlushError = error.localizedDescription
                return sent
            }
        }
        return sent
    }

    // MARK: - Merge & Remap Helpers

    private func rewriteLocalId(_ localId: String, to serverId: String) {
        guard items.count > 1 else { return }
        for i in 1..<items.count {
            switch items[i] {
            case .updateCalendarEvent(let id, let eventId, let title, let payload, let createdAt) where eventId == localId:
                items[i] = .updateCalendarEvent(id: id, eventId: serverId, title: title, payload: payload, createdAt: createdAt)
            case .deleteCalendarEvent(let id, let eventId, let title, let createdAt) where eventId == localId:
                items[i] = .deleteCalendarEvent(id: id, eventId: serverId, title: title, createdAt: createdAt)
            case .updateCalendarReminder(let id, let reminderId, let title, let payload, let createdAt) where reminderId == localId:
                items[i] = .updateCalendarReminder(id: id, reminderId: serverId, title: title, payload: payload, createdAt: createdAt)
            case .deleteCalendarReminder(let id, let reminderId, let title, let createdAt) where reminderId == localId:
                items[i] = .deleteCalendarReminder(id: id, reminderId: serverId, title: title, createdAt: createdAt)
            case .upsertSavedPlace(let id, let existingLocalId, var payload, let createdAt)
                where existingLocalId == localId || payload.id == localId:
                payload.id = serverId
                items[i] = .upsertSavedPlace(id: id, localId: nil, payload: payload, createdAt: createdAt)
            case .deleteSavedPlace(let id, let placeId, let label, let createdAt) where placeId == localId:
                items[i] = .deleteSavedPlace(id: id, placeId: serverId, label: label, createdAt: createdAt)
            default:
                break
            }
        }
    }

    private static func mergeEventUpdate(_ update: UpdateCalendarEventBody, into create: inout CreateCalendarEventBody) {
        if let v = update.calendarName { create.calendarName = v }
        if let v = update.calendarColor { create.calendarColor = v }
        if let v = update.title { create.title = v }
        if let v = update.notes { create.notes = v }
        if let v = update.location { create.location = v }
        if let v = update.locationTitle { create.locationTitle = v }
        if update.clearCoords == true {
            create.locationLat = nil
            create.locationLng = nil
        } else {
            if let v = update.locationLat { create.locationLat = v }
            if let v = update.locationLng { create.locationLng = v }
        }
        if let v = update.url { create.url = v }
        if let v = update.startAt { create.startAt = v }
        if let v = update.endAt { create.endAt = v }
        if let v = update.allDay { create.allDay = v }
        if let v = update.timezone { create.timezone = v }
        if let v = update.status { create.status = v }
        if let v = update.attendees { create.attendees = v }
        if let v = update.recurrenceRule { create.recurrenceRule = v }
    }

    private static func mergeEventUpdate(_ update: UpdateCalendarEventBody, into base: inout UpdateCalendarEventBody) {
        if let v = update.calendarName { base.calendarName = v }
        if let v = update.calendarColor { base.calendarColor = v }
        if let v = update.title { base.title = v }
        if let v = update.notes { base.notes = v }
        if let v = update.location { base.location = v }
        if let v = update.locationTitle { base.locationTitle = v }
        if update.clearCoords == true {
            base.clearCoords = true
            base.locationLat = nil
            base.locationLng = nil
        } else if update.locationLat != nil || update.locationLng != nil {
            base.clearCoords = nil
            if let v = update.locationLat { base.locationLat = v }
            if let v = update.locationLng { base.locationLng = v }
        }
        if let v = update.url { base.url = v }
        if let v = update.startAt { base.startAt = v }
        if let v = update.endAt { base.endAt = v }
        if let v = update.allDay { base.allDay = v }
        if let v = update.timezone { base.timezone = v }
        if let v = update.status { base.status = v }
        if let v = update.attendees { base.attendees = v }
        if let v = update.recurrenceRule { base.recurrenceRule = v }
    }

    private static func mergeReminderUpdate(_ update: UpdateCalendarReminderBody, into create: inout CreateCalendarReminderBody) {
        if let v = update.listName { create.listName = v }
        if let v = update.title { create.title = v }
        if let v = update.notes { create.notes = v }
        if update.clearDue == true {
            create.dueAt = nil
        } else if let v = update.dueAt {
            create.dueAt = v
        }
        if let v = update.priority { create.priority = v }
        if let v = update.completed { create.completed = v }
    }

    private static func mergeReminderUpdate(_ update: UpdateCalendarReminderBody, into base: inout UpdateCalendarReminderBody) {
        if let v = update.listName { base.listName = v }
        if let v = update.title { base.title = v }
        if let v = update.notes { base.notes = v }
        if update.clearDue == true {
            base.clearDue = true
            base.dueAt = nil
        } else if let v = update.dueAt {
            base.clearDue = nil
            base.dueAt = v
        }
        if let v = update.priority { base.priority = v }
        if let v = update.completed { base.completed = v }
    }

    private func persist() {
        do {
            try FileManager.default.createDirectory(
                at: fileURL.deletingLastPathComponent(),
                withIntermediateDirectories: true
            )
            let data = try JSONEncoder().encode(items)
            try data.write(to: fileURL, options: .atomic)
            try? FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: fileURL.path)
        } catch {
            // Best effort; in-memory queue stays intact.
        }
    }

    private static func loadFromDisk(_ url: URL) -> [OfflineQueuedAction] {
        guard let data = try? Data(contentsOf: url),
              let decoded = try? JSONDecoder().decode([OfflineQueuedAction].self, from: data)
        else { return [] }
        return decoded
    }
}
