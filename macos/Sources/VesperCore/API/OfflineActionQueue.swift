import Foundation
import Observation
import VesperClient

/// Logical grouping of queued offline actions for UI inspection and filtering.
public typealias OfflineActionCategory = OqActionCategory

extension OqActionCategory: RawRepresentable, CaseIterable {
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
public enum OfflineQueuedAction: Sendable, Equatable, Identifiable {
    case quickCapture(id: UUID, text: String, createdAt: Date)
    case chatDraft(id: UUID, chatId: String, body: String, createdAt: Date)

    public var id: UUID {
        switch self {
        case .quickCapture(let id, _, _), .chatDraft(let id, _, _, _):
            return id
        }
    }

    public var createdAt: Date {
        switch self {
        case .quickCapture(_, _, let at), .chatDraft(_, _, _, let at):
            return at
        }
    }

    public var category: OfflineActionCategory {
        switch self {
        case .quickCapture: .capture
        case .chatDraft: .chat
        }
    }

    public var kindLabel: String { oqActionKindLabel(record: toRustRecord()) }
    public var systemImage: String { oqActionSystemImage(kind: toRustRecord().kind) }
    public var summary: String { oqActionSummary(record: toRustRecord()) }

    fileprivate func toRustRecord() -> OqActionRecord {
        let ts = Int64((createdAt.timeIntervalSince1970 * 1000.0).rounded())
        switch self {
        case .quickCapture(_, let text, _):
            return OqActionRecord(
                id: id.uuidString, kind: .quickCapture, category: .capture,
                targetId: nil, localId: nil, label: nil, text: text,
                payloadJson: nil, createdAtMs: ts, retryCount: 0, status: .pending, lastError: nil
            )
        case .chatDraft(_, let chatId, let body, _):
            return OqActionRecord(
                id: id.uuidString, kind: .chatDraft, category: .chat,
                targetId: chatId, localId: nil, label: nil, text: body,
                payloadJson: nil, createdAtMs: ts, retryCount: 0, status: .pending, lastError: nil
            )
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
        default:
            return nil
        }
    }
}

/// Durable local SQLite queue backed by Rust `OqOfflineQueue` (`rusqlite`) with Rust-planned
/// HTTP FIFO replay (`CrClientRuntime` / `oqBuildReplayRequest`).
@MainActor
@Observable
public final class OfflineActionQueue {
    public nonisolated static let localIdPrefix = "local-"

    public private(set) var items: [OfflineQueuedAction] = []
    public private(set) var isFlushing = false
    public private(set) var lastSyncedAt: Date?
    public private(set) var lastFlushError: String?

    @ObservationIgnored private let store: OqOfflineQueue
    @ObservationIgnored private let runtime: CrClientRuntime?

    public convenience init(fileURL: URL) {
        let opened = (try? OqOfflineQueue.open(path: fileURL.path)) ?? (try! OqOfflineQueue.openInMemory())
        self.init(store: opened, runtime: nil)
    }

    init(store: OqOfflineQueue, runtime: CrClientRuntime?) {
        self.store = store
        self.runtime = runtime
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

    // MARK: - Management & Rust-Planned FIFO Replay

    public func remove(id: UUID) {
        _ = try? store.remove(id: id.uuidString)
        syncFromStore()
    }

    public func clearAll() {
        _ = try? store.clear()
        items.removeAll()
        lastFlushError = nil
    }

    /// Replays queued actions FIFO against `client` using Rust's `CrClientRuntime` / `oqBuildReplayRequest`.
    @discardableResult
    public func flush(using client: APIClient) async -> Int {
        guard !isFlushing, !items.isEmpty else { return 0 }
        isFlushing = true
        lastFlushError = nil
        defer { isFlushing = false }

        var sent = 0
        while let step = nextReplayStep() {
            do {
                var responseData = Data()
                if !step.skip {
                    let body = step.bodyJson.map { Data($0.utf8) }
                    responseData = try await client.request(step.method, step.path, body: body)
                }
                finishReplaySuccess(step: step, responseData: responseData)
                sent += 1
                lastSyncedAt = Date()
                syncFromStore()
            } catch let error as APIError {
                lastFlushError = error.userMessage
                switch error {
                case .unreachable, .timeout, .unauthorized:
                    finishReplayFailure(id: step.actionId, httpStatus: nil, isConnectivityOrAuthError: true, errorMessage: error.userMessage)
                    return sent
                case .http(let status, _) where status >= 0 && status <= Int(UInt16.max):
                    let disposition = finishReplayFailure(id: step.actionId, httpStatus: UInt16(status), isConnectivityOrAuthError: false, errorMessage: error.userMessage)
                    if disposition == .retryLater { return sent }
                    syncFromStore()
                default:
                    _ = try? store.popFront()
                    syncFromStore()
                }
            } catch {
                lastFlushError = error.localizedDescription
                finishReplayFailure(id: step.actionId, httpStatus: nil, isConnectivityOrAuthError: true, errorMessage: error.localizedDescription)
                return sent
            }
        }
        return sent
    }

    private func nextReplayStep() -> OqReplayRequest? {
        if let runtime {
            return (try? runtime.beginNextOfflineReplay()) ?? nil
        }
        guard let head = store.peek() else { return nil }
        _ = try? store.markFlushing(id: head.id)
        return oqBuildReplayRequest(record: head)
    }

    private func finishReplaySuccess(step: OqReplayRequest, responseData: Data) {
        if let runtime {
            _ = try? runtime.finishOfflineReplaySuccess(
                localId: step.localId,
                responseBody: responseData
            )
            return
        }
        if let localId = step.localId, !localId.isEmpty,
           let serverId = oqExtractCreatedId(responseBody: responseData) {
            _ = try? store.rewriteLocalId(localId: localId, serverId: serverId)
        }
        _ = try? store.popFront()
    }

    @discardableResult
    private func finishReplayFailure(
        id: String,
        httpStatus: UInt16?,
        isConnectivityOrAuthError: Bool,
        errorMessage: String
    ) -> OqFlushDecision {
        if let runtime, let outcome = try? runtime.finishOfflineReplayFailure(
            actionId: id,
            httpStatus: httpStatus,
            isConnectivityOrAuthError: isConnectivityOrAuthError,
            errorMessage: errorMessage
        ) {
            return outcome.decision
        }
        if !isConnectivityOrAuthError, let status = httpStatus {
            let decision = oqClassifyHttpFlushError(status: status)
            switch decision {
            case .retryLater:
                _ = try? store.markRetry(id: id, errorMessage: errorMessage)
            case .dropPermanent:
                _ = try? store.popFront()
            }
            return decision
        }
        _ = try? store.markRetry(id: id, errorMessage: errorMessage)
        return .retryLater
    }

    private func syncFromStore() {
        items = store.list().compactMap(OfflineQueuedAction.fromRustRecord)
    }

    private static func ms(_ date: Date) -> Int64 {
        Int64((date.timeIntervalSince1970 * 1000.0).rounded())
    }
}
