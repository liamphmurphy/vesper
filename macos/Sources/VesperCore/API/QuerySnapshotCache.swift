import Foundation
import VesperClient

/// Governs which API responses may be persisted to the local-first SQLite read cache.
public enum QueryCachePolicy {
    public static let maxEntryBytes = Int(qsMaxEntryBytes())

    public static func isCacheable(method: String, key: QueryKey) -> Bool {
        qsIsCacheable(method: method, segments: key.segments)
    }

    public static func sanitize(
        key: QueryKey,
        data: Data,
        excludedChatIDs: inout Set<String>,
        newlyExcludedChatIDs: inout [String]
    ) -> Data? {
        let result = qsSanitizePayload(segments: key.segments, data: data, excludedChatIds: Array(excludedChatIDs))
        for chatID in result.newlyExcludedChatIds where excludedChatIDs.insert(chatID).inserted {
            newlyExcludedChatIDs.append(chatID)
        }
        return result.payload
    }
}

/// Thin Sendable wrapper around Rust `QsSnapshotCache` (`rusqlite` WAL mode, `0600` permissions).
public final class QuerySnapshotCache: @unchecked Sendable {
    private let cache: QsSnapshotCache

    init(cache: QsSnapshotCache) {
        self.cache = cache
    }

    public convenience init?(databaseURL: URL, namespace: String = "local", maxBytes: Int = 64 * 1024 * 1024) {
        guard let opened = try? QsSnapshotCache.open(
            path: databaseURL.path,
            namespace: namespace,
            maxBytes: UInt64(max(1024 * 1024, maxBytes))
        ) else { return nil }
        self.init(cache: opened)
    }

    public convenience init?(inMemoryNamespace namespace: String = "local", maxBytes: Int = 64 * 1024 * 1024) {
        guard let opened = try? QsSnapshotCache.openInMemory(
            namespace: namespace,
            maxBytes: UInt64(max(1024 * 1024, maxBytes))
        ) else { return nil }
        self.init(cache: opened)
    }

    public var currentNamespace: String { cache.currentNamespace() }
    public var hasAnyEntries: Bool { cache.hasAnyEntries() }
    public var entryCount: Int { Int(cache.count()) }
    public var totalBytes: Int { Int(cache.totalBytes()) }

    public func switchNamespace(_ next: String) { cache.switchNamespace(next: next) }

    public func load(key: QueryKey) -> (data: Data, updatedAt: Date)? {
        cache.loadForKey(key: key.description, segments: key.segments).map {
            ($0.data, Date(timeIntervalSince1970: Double($0.updatedAtMs) / 1000.0))
        }
    }

    public func save(key: QueryKey, method: String = "GET", data: Data, updatedAt: Date = Date()) {
        _ = try? cache.saveWithPolicy(
            key: key.description, method: method, segments: key.segments, bytes: data,
            updatedAtMs: Int64((updatedAt.timeIntervalSince1970 * 1000.0).rounded())
        )
    }

    public func remove(key: QueryKey) { _ = try? cache.remove(key: key.description) }
    public func removePrefix(_ prefix: String) { _ = try? cache.removePrefix(prefix: prefix) }
    public func purgeChat(id: String) { _ = try? cache.removeChatEntries(chatId: id) }

    public func purgeOlderThan(_ cutoff: Date) {
        _ = try? cache.purgeOlderThan(cutoffMs: Int64((cutoff.timeIntervalSince1970 * 1000.0).rounded()))
    }

    public func pruneToBudget(maxBytes: Int, targetRatio: Double = 0.85) {
        _ = try? cache.pruneToBudget(maxBytes: UInt64(max(0, maxBytes)), targetRatio: targetRatio)
    }

    public func clearNamespace(_ target: String? = nil) { _ = try? cache.clearNamespace(target: target) }
    public func clearAll() { _ = try? cache.clear() }
}
