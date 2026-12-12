import Foundation
import Observation
import VesperClient

/// Portable Server Profile types owned by Rust `vesper-client-store::profiles`.
public typealias ServerProfile = CrServerProfile
public typealias ServerProfileKind = CrProfileKind
public typealias ServerProfileAuthMode = CrProfileAuthMode
public typealias ServerTransportKind = CrTransportKind
public typealias ServerEndpointCandidate = CrEndpointCandidate
public typealias RuntimeConnectionPhase = CrConnectionPhase
public typealias RuntimeSnapshot = CrRuntimeSnapshot

extension CrServerProfile: Identifiable {}

/// Unified `@MainActor @Observable` handle over Rust `CrClientRuntime`.
///
/// Owns Server Profiles (`profiles.sqlite`), connection/failover state, the shared
/// SQLite `QueryStore` snapshot cache, durable FIFO `OfflineActionQueue`, and
/// live `ChatStreamStore`, exposing a coarse `invalidationTick` so SwiftUI views
/// redraw on state transitions without duplicating transport/store logic in Swift.
@MainActor
@Observable
public final class VesperStore {
    public private(set) var snapshot: RuntimeSnapshot
    public private(set) var profiles: [ServerProfile] = []
    public private(set) var activeProfile: ServerProfile?

    /// Shared stores backed by the same Rust `CrClientRuntime` SQLite/memory handles.
    public let queryStore: QueryStore
    public let offlineQueue: OfflineActionQueue
    public let chatStreamStore: ChatStreamStore

    @ObservationIgnored public let runtime: CrClientRuntime

    public var invalidationTick: UInt64 { snapshot.invalidationTick }
    public var connectionPhase: RuntimeConnectionPhase { snapshot.phase }
    public var pendingOfflineCount: Int { Int(snapshot.pendingOfflineCount) }

    /// Opens a persistent store under `storageDirectory` (storing `profiles.sqlite`,
    /// `query-snapshots.sqlite`, and `offline-queue.sqlite`).
    public init(
        storageDirectory: URL,
        namespace: String = "local",
        staleAfter: TimeInterval = 30,
        cacheMaxBytes: Int = 64 * 1024 * 1024,
        legacyOfflineQueueURL: URL? = nil
    ) {
        let staleMs = Int64((staleAfter * 1000.0).rounded())
        let maxBytes = UInt64(max(1024 * 1024, cacheMaxBytes))
        let rt = (try? CrClientRuntime.open(
            storageDir: storageDirectory.path,
            namespace: namespace,
            staleAfterMs: staleMs,
            cacheMaxBytes: maxBytes
        )) ?? (try! CrClientRuntime.openInMemory(
            namespace: namespace,
            staleAfterMs: staleMs,
            cacheMaxBytes: maxBytes
        ))
        self.runtime = rt
        self.snapshot = rt.snapshot()
        self.queryStore = QueryStore(
            coordinator: rt.queryCoordinator(),
            snapshotCache: QuerySnapshotCache(cache: rt.snapshotCache()),
            staleAfter: staleAfter
        )
        self.offlineQueue = OfflineActionQueue(
            store: rt.offlineQueue(),
            legacyFileURL: legacyOfflineQueueURL ?? storageDirectory.appendingPathComponent("offline-queue.json")
        )
        self.chatStreamStore = ChatStreamStore(core: rt.streamStore())
        refreshProfiles()
    }

    /// Opens an ephemeral in-memory store for tests and SwiftUI previews.
    public init(
        inMemoryNamespace namespace: String = "local",
        staleAfter: TimeInterval = 30,
        cacheMaxBytes: Int = 8 * 1024 * 1024
    ) {
        let staleMs = Int64((staleAfter * 1000.0).rounded())
        let maxBytes = UInt64(max(1024 * 1024, cacheMaxBytes))
        let rt = try! CrClientRuntime.openInMemory(
            namespace: namespace,
            staleAfterMs: staleMs,
            cacheMaxBytes: maxBytes
        )
        self.runtime = rt
        self.snapshot = rt.snapshot()
        self.queryStore = QueryStore(
            coordinator: rt.queryCoordinator(),
            snapshotCache: QuerySnapshotCache(cache: rt.snapshotCache()),
            staleAfter: staleAfter
        )
        self.offlineQueue = OfflineActionQueue(store: rt.offlineQueue(), legacyFileURL: nil)
        self.chatStreamStore = ChatStreamStore(core: rt.streamStore())
        refreshProfiles()
    }

    // MARK: - Server Profiles (Plane 3 §3.1)

    @discardableResult
    public func upsertProfile(_ profile: ServerProfile, setActive: Bool = true) throws -> ServerProfile {
        _ = try runtime.upsertProfile(profile: profile, setActive: setActive)
        refreshState()
        return profile
    }

    @discardableResult
    public func selectProfile(id: String) throws -> ServerProfile {
        let selected = try runtime.selectProfile(id: id)
        refreshState()
        return selected
    }

    @discardableResult
    public func removeProfile(id: String) throws -> Bool {
        let removed = try runtime.removeProfile(id: id)
        refreshState()
        return removed
    }

    public func setBonjourLANHosts(_ hosts: [String]) {
        runtime.setBonjourLanHosts(hosts: hosts)
    }

    public func candidateEndpoints(for profileId: String? = nil) -> [ServerEndpointCandidate] {
        runtime.candidateEndpoints(profileId: profileId)
    }

    /// Activates a live `APIClient` session for `endpointURL` and updates the shared `QueryStore`.
    public func activateConnection(
        client: APIClient,
        endpointURL: URL,
        transport: ServerTransportKind,
        namespace: String
    ) {
        let nowMs = Int64((Date().timeIntervalSince1970 * 1000.0).rounded())
        _ = runtime.activateConnection(
            endpointUrl: endpointURL.absoluteString,
            transport: transport,
            namespace: namespace,
            nowMs: nowMs
        )
        queryStore.setClient(client, namespace: namespace)
        refreshState()
    }

    public func markUnpaired() {
        _ = runtime.markUnpaired()
        queryStore.setClient(nil)
        queryStore.clearSnapshotCache()
        offlineQueue.clearAll()
        chatStreamStore.clearAll()
        refreshState()
    }

    public func markConnecting() {
        _ = runtime.markConnecting()
        refreshState()
    }

    public func markUnreachable(_ message: String) {
        _ = runtime.markUnreachable(message: message)
        refreshState()
    }

    /// Routes one server event through Rust `CrClientRuntime` and reconciles observable stores.
    @discardableResult
    public func handleServerEvent(_ event: ServerEvent) -> CrSseLineOutcome {
        let now = Date()
        let outcome = runtime.applyServerEvent(
            event: event,
            nowMs: Int64((now.timeIntervalSince1970 * 1000.0).rounded()),
            nowEpoch: now.timeIntervalSince1970
        )
        chatStreamStore.applyRuntimeOutcome(outcome, event: event)
        if let effect = outcome.invalidationEffect {
            queryStore.applyInvalidationEffect(effect)
        }
        snapshot = runtime.snapshot()
        return outcome
    }

    public func refreshState() {
        refreshProfiles()
        snapshot = runtime.snapshot()
    }

    private func refreshProfiles() {
        let store = runtime.profiles()
        profiles = store.list()
        activeProfile = store.activeProfile()
    }
}
