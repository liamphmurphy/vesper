import Foundation
import VesperClient

/// A block drawn once off-screen: a one-page PDF (vector, so it stays sharp at any zoom) and its size
/// in points. `svg` is the self-contained SVG Save to Library sends, for diagrams; `ascent` is how far
/// the baseline sits below the top, for math set inline with text.

/// A least-recently-used cache with a count and a cost limit, safe from any thread. Rendered embeds
/// are keyed per message, theme and source (`EmbedCacheKey`), so a transcript that scrolls back, or a
/// theme that flips back, draws nothing again.
public final class EmbedLRUCache<Key: Hashable & Sendable, Value: Sendable>: @unchecked Sendable {
    public let countLimit: Int
    public let costLimit: Int

    private let lock = NSLock()
    private var entries: [Key: (value: Value, cost: Int)] = [:]
    /// Least recent first.
    private var order: [Key] = []
    private var totalCost = 0

    public init(countLimit: Int, costLimit: Int = .max) {
        self.countLimit = max(1, countLimit)
        self.costLimit = max(1, costLimit)
    }

    public func value(for key: Key) -> Value? {
        lock.lock()
        defer { lock.unlock() }
        guard let entry = entries[key] else { return nil }
        touch(key)
        return entry.value
    }

    /// Stores `value`, then drops the least recently used entries until both limits hold. An entry
    /// costing more than the whole limit isn't kept.
    public func insert(_ value: Value, for key: Key, cost: Int = 0) {
        lock.lock()
        defer { lock.unlock() }
        var keyByToken: [String: Key] = [:]
        var tokenByKey: [Key: String] = [:]
        var planEntries: [EmLruEntry] = []
        for (idx, k) in order.enumerated() {
            let tok = String(idx)
            keyByToken[tok] = k
            tokenByKey[k] = tok
            planEntries.append(EmLruEntry(key: tok, cost: Int64(entries[k]?.cost ?? 0)))
        }
        let targetTok = tokenByKey[key] ?? "new"
        keyByToken[targetTok] = key
        let plan = emLruPlanInsert(
            entries: planEntries,
            countLimit: Int64(countLimit),
            costLimit: Int64(costLimit),
            key: targetTok,
            cost: Int64(cost)
        )
        guard plan.accepted else { return }
        entries[key] = (value, cost)
        for evictedTok in plan.evictedKeys {
            if let k = keyByToken[evictedTok] {
                entries.removeValue(forKey: k)
            }
        }
        order = plan.nextOrder.compactMap { keyByToken[$0] }
        totalCost = Int(plan.totalCost)
    }

    public func removeValue(for key: Key) {
        lock.lock()
        defer { lock.unlock() }
        guard let old = entries.removeValue(forKey: key) else { return }
        totalCost -= old.cost
        order.removeAll { $0 == key }
    }

    public func removeAll() {
        lock.lock()
        defer { lock.unlock() }
        entries.removeAll()
        order.removeAll()
        totalCost = 0
    }

    public var count: Int {
        lock.lock()
        defer { lock.unlock() }
        return entries.count
    }

    /// Keys from least to most recently used.
    public var keys: [Key] {
        lock.lock()
        defer { lock.unlock() }
        return order
    }

    private func touch(_ key: Key) {
        if order.last == key { return }
        order.removeAll { $0 == key }
        order.append(key)
    }
}

/// The app-wide cache of drawn embeds: 400 entries or 96 MB of PDF, whichever comes first.
public enum EmbedRenderCache {
    public static let shared = EmbedLRUCache<EmbedCacheKey, RenderedEmbed>(countLimit: 400, costLimit: 96 << 20)
}

