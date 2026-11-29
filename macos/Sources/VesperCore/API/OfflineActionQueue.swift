import Foundation
import Observation

/// A user-authored action queued while offline (flight mode or booting stack) to replay automatically
/// once an `APIClient` reconnects.
public enum OfflineQueuedAction: Codable, Sendable, Equatable, Identifiable {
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

    public var summary: String {
        switch self {
        case .quickCapture(_, let text, _):
            return String(text.trimmingCharacters(in: .whitespacesAndNewlines).prefix(80))
        case .chatDraft(_, _, let body, _):
            return String(body.trimmingCharacters(in: .whitespacesAndNewlines).prefix(80))
        }
    }
}

/// Durable local queue for offline Quick Captures and chat drafts, shared across macOS and iOS.
@MainActor
@Observable
public final class OfflineActionQueue {
    public private(set) var items: [OfflineQueuedAction] = []
    public private(set) var isFlushing = false

    @ObservationIgnored private let fileURL: URL

    public init(fileURL: URL) {
        self.fileURL = fileURL
        self.items = Self.loadFromDisk(fileURL)
    }

    public var pendingCount: Int { items.count }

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

    public func remove(id: UUID) {
        items.removeAll { $0.id == id }
        persist()
    }

    public func clearAll() {
        items.removeAll()
        try? FileManager.default.removeItem(at: fileURL)
    }

    /// Replays queued actions FIFO against `client`. Stops early on transient connectivity errors
    /// (`.unreachable` / `.timeout`) so remaining items stay safely queued for the next reconnect.
    @discardableResult
    public func flush(using client: APIClient) async -> Int {
        guard !isFlushing, !items.isEmpty else { return 0 }
        isFlushing = true
        defer { isFlushing = false }

        var sent = 0
        while let next = items.first {
            do {
                switch next {
                case .quickCapture(_, let text, _):
                    switch Capture.buildCaptureRequest(CaptureInput(kind: .note, text: text)) {
                    case .success(let call):
                        _ = try await client.send(call)
                    case .failure:
                        // Invalid empty note — drop so it doesn't poison the queue.
                        break
                    }
                case .chatDraft(_, let chatId, let body, _):
                    let payload = try JSONEncoder().encode(API.NewChatMessage(body: body))
                    _ = try await client.request("POST", "/api/v1/chats/\(APIPath.escape(chatId))/messages", body: payload)
                }
                items.removeFirst()
                sent += 1
                persist()
            } catch let error as APIError {
                switch error {
                case .unreachable, .timeout, .unauthorized:
                    return sent
                default:
                    // Permanent 4xx/validation error on this item: drop so later items still flush.
                    items.removeFirst()
                    persist()
                }
            } catch {
                return sent
            }
        }
        return sent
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
