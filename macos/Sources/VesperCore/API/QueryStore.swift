import Foundation
import Observation
import VesperClient

/// One cached query: the last answer, the last error, and whether a fetch is in flight. Views read
/// it directly; it is `@Observable`, so they redraw when it changes.
@MainActor
@Observable
public final class QueryEntry<Value: Sendable> {
    public let key: QueryKey
    public internal(set) var data: Value?
    public internal(set) var error: APIError?
    public internal(set) var isFetching = false
    public internal(set) var updatedAt: Date?
    /// True while `data` was hydrated from the local SQLite snapshot cache and hasn't yet reconciled with live server data.
    public internal(set) var isFromCache = false
    @ObservationIgnored public internal(set) var isInvalidated = false

    @ObservationIgnored let method: String
    @ObservationIgnored let fetch: @Sendable (APIClient) async throws -> (Value, Data)
    @ObservationIgnored var observers = 0
    /// Observers held by mounted-but-hidden tab scopes; they keep entries alive across GC and
    /// session switches without triggering background refetches until the tab is visible again.
    @ObservationIgnored var inactiveObservers = 0
    /// True when a caller asked to fetch this entry while `QueryStore.client` was nil.
    @ObservationIgnored var pendingLoad = false
    @ObservationIgnored var lastUsed: Date
    @ObservationIgnored var task: Task<Void, Never>?

    init(
        key: QueryKey,
        method: String = "GET",
        now: Date,
        fetch: @escaping @Sendable (APIClient) async throws -> (Value, Data)
    ) {
        self.key = key
        self.method = method
        self.lastUsed = now
        self.fetch = fetch
    }

    /// True while there's an answer to show, even a stale one.
    public var hasData: Bool { data != nil }
}

/// The type-erased side of `QueryEntry` the store works with.
@MainActor
protocol StoredQuery: AnyObject {
    var key: QueryKey { get }
    var observers: Int { get set }
    var inactiveObservers: Int { get set }
    var pendingLoad: Bool { get set }
    var lastUsed: Date { get set }
    var isFetching: Bool { get }
    var isInvalidated: Bool { get }
    func markInvalidated()
    func cancel()
    func refetch(in store: QueryStore)
    func revalidateIfNeeded(in store: QueryStore)
    func makeReplacement(now: Date) -> any StoredQuery
}

extension QueryEntry: StoredQuery {
    func markInvalidated() { isInvalidated = true }
    func cancel() { task?.cancel() }
    func refetch(in store: QueryStore) { store.refetchNow(self) }
    func revalidateIfNeeded(in store: QueryStore) { store.revalidateIfNeeded(self) }
    func makeReplacement(now: Date) -> any StoredQuery {
        let fresh = QueryEntry<Value>(key: key, method: method, now: now, fetch: fetch)
        fresh.observers = observers
        fresh.inactiveObservers = inactiveObservers
        fresh.pendingLoad = pendingLoad
        return fresh
    }
}

/// A local change applied to a cached query before a mutation lands, undone if it fails.
@MainActor
public struct OptimisticUpdate {
    let key: QueryKey
    let apply: (QueryStore) -> (() -> Void)?

    /// Changes the cached answer of `request` in place. Does nothing when nothing is cached yet.
    public static func update<V: Sendable>(_ request: APIRequest<V>, _ change: @escaping (inout V) -> Void) -> OptimisticUpdate {
        OptimisticUpdate(key: request.key) { store in
            guard let entry = store.existingEntry(request), var value = entry.data else { return nil }
            let previous = value
            change(&value)
            store.write(value, to: entry)
            return { [weak entry, weak store] in
                guard let entry, let store else { return }
                store.write(previous, to: entry)
            }
        }
    }
}

/// Shared backing state for a root `QueryStore` and any per-tab scopes created via `scoped(...)`.
@MainActor
@Observable
final class QueryStoreBacking {
    var client: APIClient?
    /// Incremented whenever `setClient(_:)` replaces entries; read by `entry(_:)` so mounted views
    /// re-evaluate and subscribe to the replacement `QueryEntry` instances.
    var sessionGeneration = 0

    @ObservationIgnored var entries: [QueryKey: any StoredQuery] = [:]
    @ObservationIgnored var entriesByCanonical: [String: any StoredQuery] = [:]
    @ObservationIgnored let coordinator: QsQueryCoordinator
    @ObservationIgnored let staleAfter: TimeInterval
    @ObservationIgnored let now: () -> Date
    @ObservationIgnored let snapshotCache: QuerySnapshotCache?
    @ObservationIgnored var hasConnectedOnce = false

    init(
        client: APIClient?,
        staleAfter: TimeInterval,
        now: @escaping () -> Date,
        snapshotCache: QuerySnapshotCache?,
        coordinator: QsQueryCoordinator? = nil
    ) {
        self.client = client
        self.staleAfter = staleAfter
        self.coordinator = coordinator ?? QsQueryCoordinator(staleAfterMs: Int64((staleAfter * 1000.0).rounded()))
        self.now = now
        self.snapshotCache = snapshotCache
        self.hasConnectedOnce = client != nil
    }

    func nowMs() -> Int64 {
        Int64((now().timeIntervalSince1970 * 1000.0).rounded())
    }
}

/// The native screens' shared data cache: the Swift counterpart of the web's React Query client.
///
/// - Queries are keyed by their request's path and query string, so every window and screen that asks
///   for `API.getTicket(key: "PAY-1")` shares one entry and one fetch.
/// - `handle(_:)` takes the /events change hints and marks matching entries stale (the same table
///   as the web, `LiveUpdates`); entries a view is observing refetch at once, the rest on next use.
/// - `scoped(initiallyActive:)` creates a lightweight view into the same cache whose observations
///   can be paused while its tab is hidden (`setActive(false)`) and revalidated once on focus
///   (`setActive(true)`).
/// - `mutate` applies optimistic updates, sends the request, and rolls them back if it fails.
@MainActor
@Observable
public final class QueryStore {
    @ObservationIgnored private let backing: QueryStoreBacking
    @ObservationIgnored private let isScoped: Bool
    @ObservationIgnored private var scopeActive: Bool
    @ObservationIgnored private var scopeObserved: [QueryKey: Int] = [:]

    public var client: APIClient? { backing.client }
    public var isScopeActive: Bool { scopeActive }
    /// True when the local SQLite snapshot cache holds at least one entry for instant cold-start reads.
    public var hasSnapshotData: Bool { backing.snapshotCache?.hasAnyEntries ?? false }

    /// - Parameters:
    ///   - staleAfter: how long an answer counts as fresh; using an older one refetches it in the background.
    ///   - now: the clock, for tests.
    ///   - snapshotCache: optional SQLite snapshot cache for instant cold-start hydration and offline reads.
    public init(
        client: APIClient? = nil,
        staleAfter: TimeInterval = 30,
        now: @escaping () -> Date = Date.init,
        snapshotCache: QuerySnapshotCache? = nil
    ) {
        self.backing = QueryStoreBacking(client: client, staleAfter: staleAfter, now: now, snapshotCache: snapshotCache)
        self.isScoped = false
        self.scopeActive = true
    }

    init(
        coordinator: QsQueryCoordinator,
        snapshotCache: QuerySnapshotCache?,
        staleAfter: TimeInterval = 30,
        now: @escaping () -> Date = Date.init
    ) {
        self.backing = QueryStoreBacking(
            client: nil,
            staleAfter: staleAfter,
            now: now,
            snapshotCache: snapshotCache,
            coordinator: coordinator
        )
        self.isScoped = false
        self.scopeActive = true
    }

    public func clearSnapshotCache() {
        backing.snapshotCache?.clearAll()
    }

    private init(backing: QueryStoreBacking, initiallyActive: Bool) {
        self.backing = backing
        self.isScoped = true
        self.scopeActive = initiallyActive
    }

    /// Creates a tab-scoped handle sharing this store's cache and client. Pausing the scope with
    /// `setActive(false)` stops SSE invalidations from refetching this tab's queries while hidden;
    /// `setActive(true)` revalidates invalidated or stale entries once.
    public func scoped(initiallyActive: Bool = true) -> QueryStore {
        QueryStore(backing: backing, initiallyActive: initiallyActive)
    }

    /// Toggles whether this scoped store actively refetches on invalidation. Calling `setActive(true)`
    /// after being hidden revalidates any observed entry that went stale or was invalidated.
    public func setActive(_ active: Bool) {
        guard isScoped, active != scopeActive else { return }
        scopeActive = active
        var keys: [String] = []
        var counts: [UInt32] = []
        keys.reserveCapacity(scopeObserved.count)
        counts.reserveCapacity(scopeObserved.count)
        for (key, count) in scopeObserved where count > 0 {
            keys.append(key.description)
            counts.append(UInt32(count))
            guard let entry = backing.entries[key] else { continue }
            if active {
                entry.inactiveObservers = max(0, entry.inactiveObservers - count)
                entry.observers += count
            } else {
                entry.observers = max(0, entry.observers - count)
                entry.inactiveObservers += count
                if entry.observers == 0 {
                    entry.pendingLoad = false
                }
            }
        }
        if active {
            let toRevalidate = backing.coordinator.activateScopeKeys(
                keys: keys,
                counts: counts,
                nowMs: backing.nowMs()
            )
            for canonical in toRevalidate {
                backing.entriesByCanonical[canonical]?.revalidateIfNeeded(in: self)
            }
        } else {
            backing.coordinator.deactivateScopeKeys(keys: keys, counts: counts)
        }
    }

    /// Releases every observation owned by this scope (safe to call on tab teardown).
    public func releaseScope() {
        guard isScoped, !scopeObserved.isEmpty else { return }
        let held = scopeObserved
        scopeObserved.removeAll()
        for (key, count) in held where count > 0 {
            for _ in 0..<count {
                backing.coordinator.removeObserver(key: key.description, active: scopeActive)
            }
            guard let entry = backing.entries[key] else { continue }
            if scopeActive {
                entry.observers = max(0, entry.observers - count)
                if entry.observers == 0 {
                    entry.pendingLoad = false
                }
            } else {
                entry.inactiveObservers = max(0, entry.inactiveObservers - count)
            }
        }
    }

    /// Switches the session.
    ///
    /// On cold start (hydrating from the local SQLite snapshot cache before the first live client
    /// connects in the same namespace), keeps painted snapshot data on screen while silently
    /// revalidating active queries in the background. Switching between live sessions or namespaces
    /// drops all in-memory entries so data never leaks across workspaces/accounts.
    public func setClient(_ client: APIClient?, namespace: String? = nil) {
        let sameNamespace: Bool = {
            guard let cache = backing.snapshotCache else { return false }
            guard let namespace else { return true }
            return cache.currentNamespace == namespace
        }()
        if let namespace, let cache = backing.snapshotCache, cache.currentNamespace != namespace {
            cache.switchNamespace(namespace)
        }

        // Cold-start reconciliation: preserve hydrated snapshot entries in place and refetch silently.
        if backing.snapshotCache != nil && !backing.hasConnectedOnce && backing.client == nil && client != nil && sameNamespace {
            backing.client = client
            backing.hasConnectedOnce = true
            let refetchKeys = Set(backing.coordinator.reconcileColdStart())
            for entry in backing.entries.values {
                entry.markInvalidated()
                if refetchKeys.contains(entry.key.description) {
                    entry.refetch(in: self)
                }
            }
            return
        }

        let previous = Array(backing.entries.values)
        for entry in previous { entry.cancel() }
        backing.entries.removeAll()
        backing.entriesByCanonical.removeAll()
        backing.client = client
        if client != nil {
            backing.hasConnectedOnce = true
        }
        let timestamp = backing.now()
        let reset = backing.coordinator.resetForSessionSwitch(
            nowMs: Int64((timestamp.timeIntervalSince1970 * 1000.0).rounded()),
            hasClient: client != nil
        )
        let retainedSet = Set(reset.retainedKeys)
        let inactiveInvalidatedSet = Set(reset.invalidatedInactiveKeys)
        let refetchSet = Set(reset.refetchKeys)

        for old in previous where retainedSet.contains(old.key.description) {
            let fresh = old.makeReplacement(now: timestamp)
            if inactiveInvalidatedSet.contains(fresh.key.description) {
                fresh.markInvalidated()
            }
            backing.entries[fresh.key] = fresh
            backing.entriesByCanonical[fresh.key.description] = fresh
            if refetchSet.contains(fresh.key.description) {
                fresh.refetch(in: self)
            }
        }
        backing.sessionGeneration = Int(reset.sessionGeneration)
    }

    // MARK: Reading

    /// The shared entry for `request`, without fetching. Safe to call while SwiftUI computes a body.
    /// When a local SQLite snapshot cache is configured, synchronously hydrates cached GET payloads
    /// so screens paint real content immediately while live reconciliation runs.
    public func entry<V: Sendable>(_ request: APIRequest<V>) -> QueryEntry<V> {
        _ = backing.sessionGeneration
        if let entry = existingEntry(request) { return entry }
        let now = backing.now()
        let entry = QueryEntry<V>(key: request.key, method: request.method, now: now) { client in
            try await client.sendWithRawData(request)
        }
        var hydrated = false
        if let cache = backing.snapshotCache,
           QueryCachePolicy.isCacheable(method: request.method, key: request.key),
           let cached = cache.load(key: request.key),
           let decoded = try? request.decoding.decode(cached.data) {
            entry.data = decoded
            entry.updatedAt = cached.updatedAt
            entry.isFromCache = true
            entry.isInvalidated = true
            hydrated = true
        }
        backing.entries[request.key] = entry
        backing.entriesByCanonical[request.key.description] = entry
        backing.coordinator.registerEntry(
            key: request.key.description,
            segments: request.key.segments,
            resources: Array(request.key.resources),
            nowMs: Int64((now.timeIntervalSince1970 * 1000.0).rounded()),
            hydratedFromCache: hydrated
        )
        return entry
    }

    /// The entry for `request`, fetching it when it has never been fetched, was invalidated, or is older
    /// than `staleAfter`. Call from `.task`/`onAppear`, not from a view body (it changes observed state).
    @discardableResult
    public func load<V: Sendable>(_ request: APIRequest<V>) -> QueryEntry<V> {
        let entry = entry(request)
        let now = backing.now()
        entry.lastUsed = now
        backing.coordinator.touchEntry(
            key: entry.key.description,
            nowMs: Int64((now.timeIntervalSince1970 * 1000.0).rounded())
        )
        // A hidden scope defers fetches until it becomes active, unless it has never loaded data.
        if isScoped && !scopeActive && entry.hasData {
            return entry
        }
        if needsFetch(entry) { startFetch(entry) }
        return entry
    }

    /// Fetches `request` now and waits for the answer (pull to refresh, tests).
    @discardableResult
    public func refetch<V: Sendable>(_ request: APIRequest<V>) async -> QueryEntry<V> {
        let entry = entry(request)
        let now = backing.now()
        entry.lastUsed = now
        backing.coordinator.touchEntry(
            key: entry.key.description,
            nowMs: Int64((now.timeIntervalSince1970 * 1000.0).rounded())
        )
        if backing.coordinator.requestRefetch(key: entry.key.description) {
            startFetch(entry)
        }
        while let task = entry.task {
            await task.value
            if entry.task == task { break }
        }
        return entry
    }

    /// While observed, an entry refetches as soon as it's invalidated. Pair every call with `stopObserving`.
    public func observe<V: Sendable>(_ request: APIRequest<V>) {
        let e = entry(request)
        let active = !isScoped || scopeActive
        backing.coordinator.addObserver(key: request.key.description, active: active)
        if isScoped {
            scopeObserved[request.key, default: 0] += 1
            if scopeActive {
                e.observers += 1
            } else {
                e.inactiveObservers += 1
            }
        } else {
            e.observers += 1
        }
    }

    public func stopObserving(_ key: QueryKey) {
        if isScoped {
            let prev = scopeObserved[key] ?? 0
            guard prev > 0 else { return }
            if prev == 1 {
                scopeObserved.removeValue(forKey: key)
            } else {
                scopeObserved[key] = prev - 1
            }
            backing.coordinator.removeObserver(key: key.description, active: scopeActive)
            guard let entry = backing.entries[key] else { return }
            if scopeActive {
                let wasObserved = entry.observers > 0
                entry.observers = max(0, entry.observers - 1)
                if wasObserved && entry.observers == 0 {
                    entry.pendingLoad = false
                }
            } else {
                entry.inactiveObservers = max(0, entry.inactiveObservers - 1)
            }
            return
        }
        backing.coordinator.removeObserver(key: key.description, active: true)
        guard let entry = backing.entries[key] else { return }
        let wasObserved = entry.observers > 0
        entry.observers = max(0, entry.observers - 1)
        if wasObserved && entry.observers == 0 {
            entry.pendingLoad = false
        }
    }

    func existingEntry<V: Sendable>(_ request: APIRequest<V>) -> QueryEntry<V>? {
        backing.entries[request.key] as? QueryEntry<V>
    }

    private func needsFetch<V>(_ entry: QueryEntry<V>) -> Bool {
        backing.coordinator.needsFetch(key: entry.key.description, nowMs: backing.nowMs())
    }

    func revalidateIfNeeded<V: Sendable>(_ entry: QueryEntry<V>) {
        let now = backing.now()
        entry.lastUsed = now
        backing.coordinator.touchEntry(
            key: entry.key.description,
            nowMs: Int64((now.timeIntervalSince1970 * 1000.0).rounded())
        )
        if needsFetch(entry) {
            startFetch(entry)
        }
    }

    private func startFetch<V: Sendable>(_ entry: QueryEntry<V>) {
        guard let client = backing.client else {
            entry.pendingLoad = true
            backing.coordinator.markPendingLoad(key: entry.key.description)
            return
        }
        entry.pendingLoad = false
        entry.isFetching = true
        let generation = backing.coordinator.beginFetch(
            key: entry.key.description,
            nowMs: backing.nowMs()
        )
        let fetch = entry.fetch
        entry.task = Task { [weak self, weak entry] in
            let result: Result<(V, Data), any Error>
            do { result = .success(try await fetch(client)) } catch { result = .failure(error) }
            guard let self, let entry else { return }
            self.finish(entry, result: result, generation: generation, client: client)
        }
    }

    private func finish<V: Sendable>(
        _ entry: QueryEntry<V>,
        result: Result<(V, Data), any Error>,
        generation: UInt64,
        client: APIClient
    ) {
        if entry.isFetching { entry.isFetching = false }
        entry.task = nil
        // A newer session, or a local write since this fetch began, makes the answer outdated.
        guard backing.client === client, (backing.entries[entry.key] as AnyObject?) === entry else { return }

        let succeeded: Bool
        let isCancellation: Bool
        switch result {
        case .success:
            succeeded = true
            isCancellation = false
        case .failure(is CancellationError):
            succeeded = false
            isCancellation = true
        case .failure:
            succeeded = false
            isCancellation = false
        }

        let completion = backing.coordinator.completeFetch(
            key: entry.key.description,
            fetchGeneration: generation,
            succeeded: succeeded,
            isCancellation: isCancellation
        )

        if completion.accepted {
            switch result {
            case .success(let (value, rawData)):
                // Skip writing identical Equatable payloads so SSE refetches while a persona is
                // working don't re-evaluate unrelated views that observe `.data`.
                if let existing = entry.data, Self.valuesEqual(existing, value) {
                    // Unchanged
                } else {
                    entry.data = value
                }
                if entry.isFromCache { entry.isFromCache = false }
                if entry.error != nil { entry.error = nil }
                let ts = backing.now()
                entry.updatedAt = ts
                entry.isInvalidated = false
                if let cache = backing.snapshotCache {
                    let key = entry.key
                    let method = entry.method
                    Task.detached(priority: .utility) {
                        cache.save(key: key, method: method, data: rawData, updatedAt: ts)
                    }
                }
            case .failure(is CancellationError):
                break
            case .failure(let error as APIError):
                if entry.error != error { entry.error = error }
            case .failure:
                if entry.error != .unreachable { entry.error = .unreachable }
            }
        }
        if completion.shouldRefetch {
            startFetch(entry)
        }
    }

    private static func valuesEqual<T>(_ lhs: T, _ rhs: T) -> Bool {
        guard let a = lhs as? any Equatable else { return false }
        return isEqualExistential(a, rhs)
    }

    private static func isEqualExistential<E: Equatable>(_ lhs: E, _ rhs: Any) -> Bool {
        guard let r = rhs as? E else { return false }
        return lhs == r
    }

    // MARK: Invalidation

    /// Marks every matching entry stale; observed ones refetch now, the rest when next loaded.
    public func invalidate(_ invalidation: QueryInvalidation) {
        guard !invalidation.isEmpty else { return }
        let rustInvalidation = QsInvalidation(
            resources: Array(invalidation.resources),
            prefixes: invalidation.prefixes,
            scopedEntities: invalidation.scopedEntities.map {
                QsScopedEntity(entity: $0.key, ids: Array($0.value))
            }
        )
        let effect = backing.coordinator.invalidate(
            invalidation: rustInvalidation,
            nowMs: backing.nowMs(),
            gcIdleMs: 300_000
        )
        applyInvalidationEffect(effect)
    }

    func applyInvalidationEffect(_ effect: QsInvalidationEffect) {
        for canonical in effect.invalidatedKeys {
            backing.entriesByCanonical[canonical]?.markInvalidated()
        }
        for canonical in effect.refetchKeys {
            backing.entriesByCanonical[canonical]?.refetch(in: self)
        }
        for canonical in effect.garbageCollectedKeys {
            if let dropped = backing.entriesByCanonical.removeValue(forKey: canonical) {
                backing.entries.removeValue(forKey: dropped.key)
            }
        }
    }

    private func markStale(_ entry: any StoredQuery) {
        entry.markInvalidated()
        if backing.coordinator.markInvalidated(key: entry.key.description) {
            entry.refetch(in: self)
        }
    }

    /// Feed every /events hint here.
    public func handle(_ event: ServerEvent) {
        invalidate(LiveUpdates.invalidation(for: event))
    }

    func refetchNow<V: Sendable>(_ entry: QueryEntry<V>) {
        if backing.coordinator.requestRefetch(key: entry.key.description) {
            startFetch(entry)
        }
    }

    /// Drops entries nobody has observed or loaded for `idle` seconds.
    public func collectGarbage(idle: TimeInterval = 300) {
        let dropped = backing.coordinator.collectGarbage(
            nowMs: backing.nowMs(),
            idleMs: Int64((idle * 1000.0).rounded())
        )
        for canonical in dropped {
            if let entry = backing.entriesByCanonical.removeValue(forKey: canonical) {
                backing.entries.removeValue(forKey: entry.key)
            }
        }
    }

    var entryCount: Int { backing.entries.count }

    // MARK: Writing

    /// Replaces the cached answer of `request` (e.g. with a mutation's answer).
    public func setData<V: Sendable>(_ value: V, for request: APIRequest<V>) {
        write(value, to: entry(request))
    }

    func write<V: Sendable>(_ value: V, to entry: QueryEntry<V>) {
        _ = backing.coordinator.recordLocalWrite(key: entry.key.description)
        entry.data = value
        entry.error = nil
        entry.updatedAt = backing.now()
    }

    /// Sends a mutation. `optimistic` updates apply first and are rolled back if it fails; on success
    /// the entries they touched and everything `invalidating` matches are refetched.
    @discardableResult
    public func mutate<V: Sendable>(
        _ request: APIRequest<V>, optimistic: [OptimisticUpdate] = [], invalidating: QueryInvalidation = QueryInvalidation()
    ) async throws -> V {
        try await runMutation(optimistic: optimistic, invalidating: invalidating) { client in
            try await client.send(request)
        }
    }

    /// Runs a Rust-backed async mutation against `backing.client` with the same optimistic-update
    /// rollback and invalidation semantics as `mutate(_:optimistic:invalidating:)`.
    @discardableResult
    public func runMutation<V: Sendable>(
        optimistic: [OptimisticUpdate] = [],
        invalidating: QueryInvalidation = QueryInvalidation(),
        _ operation: @escaping @Sendable (APIClient) async throws -> V
    ) async throws -> V {
        guard let client = backing.client else { throw APIError.unauthorized }
        let rollbacks = optimistic.compactMap { $0.apply(self) }
        do {
            let value = try await operation(client)
            // The server's answer replaces the guesses: refetch what the optimistic updates touched.
            for update in optimistic {
                if let entry = backing.entries[update.key] { markStale(entry) }
            }
            invalidate(invalidating)
            return value
        } catch {
            for rollback in rollbacks.reversed() { rollback() }
            throw error
        }
    }
}
