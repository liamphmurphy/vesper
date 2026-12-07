import Foundation
import VesperClient

/// Governs which API responses may be persisted to the local-first SQLite read cache.
/// Secrets, credentials, auth flows, transient streams, and temporary chats are NEVER written to disk.
public enum QueryCachePolicy {
    public static let maxEntryBytes = Int(qsMaxEntryBytes())

    public static func isCacheable(method: String, key: QueryKey) -> Bool {
        qsIsCacheable(method: method, segments: key.segments)
    }

    /// Sanitizes JSON payloads before persisting and discovers temporary chat IDs that must never hit disk.
    /// Returns `nil` when the response must be excluded from disk cache.
    public static func sanitize(
        key: QueryKey,
        data: Data,
        excludedChatIDs: inout Set<String>,
        newlyExcludedChatIDs: inout [String]
    ) -> Data? {
        let result = qsSanitizePayload(
            segments: key.segments,
            data: data,
            excludedChatIds: Array(excludedChatIDs)
        )
        for chatID in result.newlyExcludedChatIds {
            if excludedChatIDs.insert(chatID).inserted {
                newlyExcludedChatIDs.append(chatID)
            }
        }
        return result.payload
    }
}

/// Compact local SQLite snapshot cache backing `QueryStore` for sub-150ms cold starts and offline reads.
/// Backed by Rust `QsSnapshotCache` (`rusqlite` in WAL mode with `0600` permissions, namespace isolation,
/// temporary-chat purging, and automatic LRU size capping).
public final class QuerySnapshotCache: @unchecked Sendable {
    private let cache: QsSnapshotCache

    public init?(databaseURL: URL, namespace: String = "local", maxBytes: Int = 64 * 1024 * 1024) {
        let clamped = UInt64(max(1024 * 1024, maxBytes))
        guard let opened = try? QsSnapshotCache.open(
            path: databaseURL.path,
            namespace: namespace,
            maxBytes: clamped
        ) else {
            return nil
        }
        self.cache = opened
    }

    /// Creates an in-memory SQLite snapshot cache (useful for tests and ephemeral sessions).
    public init?(inMemoryNamespace namespace: String = "local", maxBytes: Int = 64 * 1024 * 1024) {
        let clamped = UInt64(max(1024 * 1024, maxBytes))
        guard let opened = try? QsSnapshotCache.openInMemory(
            namespace: namespace,
            maxBytes: clamped
        ) else {
            return nil
        }
        self.cache = opened
    }

    public var currentNamespace: String {
        cache.currentNamespace()
    }

    public func switchNamespace(_ next: String) {
        cache.switchNamespace(next: next)
    }

    /// True when at least one cached snapshot exists in the active namespace.
    public var hasAnyEntries: Bool {
        cache.hasAnyEntries()
    }

    public var entryCount: Int {
        Int(cache.count())
    }

    public var totalBytes: Int {
        Int(cache.totalBytes())
    }

    public func load(key: QueryKey) -> (data: Data, updatedAt: Date)? {
        guard let snap = cache.loadForKey(key: key.description, segments: key.segments) else {
            return nil
        }
        return (snap.data, Date(timeIntervalSince1970: Double(snap.updatedAtMs) / 1000.0))
    }

    public func save(key: QueryKey, method: String = "GET", data: Data, updatedAt: Date = Date()) {
        let updatedAtMs = Int64((updatedAt.timeIntervalSince1970 * 1000.0).rounded())
        _ = try? cache.saveWithPolicy(
            key: key.description,
            method: method,
            segments: key.segments,
            bytes: data,
            updatedAtMs: updatedAtMs
        )
    }

    public func remove(key: QueryKey) {
        _ = try? cache.remove(key: key.description)
    }

    public func removePrefix(_ prefix: String) {
        _ = try? cache.removePrefix(prefix: prefix)
    }

    public func purgeChat(id: String) {
        _ = try? cache.removeChatEntries(chatId: id)
    }

    public func purgeOlderThan(_ cutoff: Date) {
        let cutoffMs = Int64((cutoff.timeIntervalSince1970 * 1000.0).rounded())
        _ = try? cache.purgeOlderThan(cutoffMs: cutoffMs)
    }

    public func pruneToBudget(maxBytes: Int, targetRatio: Double = 0.85) {
        _ = try? cache.pruneToBudget(maxBytes: UInt64(max(0, maxBytes)), targetRatio: targetRatio)
    }

    public func clearNamespace(_ target: String? = nil) {
        _ = try? cache.clearNamespace(target: target)
    }

    public func clearAll() {
        _ = try? cache.clear()
    }
}
