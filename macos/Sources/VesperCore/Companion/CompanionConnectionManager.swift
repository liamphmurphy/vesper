import Foundation
import Observation
import VesperClient

/// Coordinates pairing, TLS pinning, automatic LAN ↔ Tailscale failover, and live SSE updates
/// for the iPhone companion app.
@MainActor
@Observable
public final class CompanionConnectionManager {
    public private(set) var state: CompanionConnectionState = .unpaired
    public private(set) var pairedHost: CompanionPairedHost?
    public private(set) var apiClient: APIClient?
    public private(set) var eventStream: EventStream?
    public private(set) var lastError: String?
    /// Monotonically incremented on every SSE event from the Mac (and on foreground resume).
    /// Views observe this directly via `@Observable` so pushed `NavigationStack` views always update.
    public private(set) var eventVersion: Int = 0
    public private(set) var lastEvent: ServerEvent?
    /// Local SQLite-backed read cache so recent chats, Spaces, and notes remain readable offline (e.g. flights).
    public let queryStore: QueryStore
    /// Durable queue of offline Quick Captures and chat drafts that replay automatically on reconnect.
    public let offlineQueue: OfflineActionQueue

    private let store: CompanionCredentialStore
    private let bonjour = CompanionBonjourBrowser()
    private let probeOverride: CompanionEndpointResolver.HealthProbe?
    private let sseConnectorOverride: SSEConnector?
    @ObservationIgnored private let disconnectFailoverDelay: Duration
    @ObservationIgnored private var isReconnecting = false
    @ObservationIgnored private var failoverTask: Task<Void, Never>?
    @ObservationIgnored private var foregroundProbeTask: Task<Void, Never>?
    @ObservationIgnored private var activeSessions: [URLSession] = []
    @ObservationIgnored var pairSessionFactory: (@Sendable (String) -> URLSession)?

    public init(
        store: CompanionCredentialStore = KeychainCompanionStore(),
        cacheDirectory: URL? = nil,
        probeOverride: CompanionEndpointResolver.HealthProbe? = nil,
        sseConnectorOverride: SSEConnector? = nil,
        disconnectFailoverDelay: Duration = .milliseconds(500)
    ) {
        self.store = store
        self.probeOverride = probeOverride
        self.sseConnectorOverride = sseConnectorOverride
        self.disconnectFailoverDelay = disconnectFailoverDelay
        let baseCacheDir = cacheDirectory
            ?? FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask).first?
                .appendingPathComponent("vesper-companion", isDirectory: true)
            ?? FileManager.default.temporaryDirectory.appendingPathComponent("vesper-companion", isDirectory: true)
        let loadedHost = store.loadHost()
        let ns = loadedHost?.deviceId ?? "companion"
        let snapshotCache = QuerySnapshotCache(
            databaseURL: baseCacheDir.appendingPathComponent("query-snapshots.sqlite"),
            namespace: ns
        )
        self.queryStore = QueryStore(snapshotCache: snapshotCache)
        self.offlineQueue = OfflineActionQueue(fileURL: baseCacheDir.appendingPathComponent("offline-queue.json"))
        let initialPhase = ccCompInitialConnectionPhase(hasHost: loadedHost != nil, hasToken: store.loadToken() != nil)
        if let host = loadedHost, initialPhase == .connecting {
            self.pairedHost = host
            self.state = .connecting
        } else {
            self.state = .unpaired
        }
    }

    /// Starts Bonjour discovery and attempts to connect to the paired Mac if one is saved.
    public func start() async {
        guard let host = store.loadHost(), store.loadToken() != nil else {
            state = .unpaired
            return
        }
        pairedHost = host
        bonjour.start(serviceType: host.bonjourService)
        await reconnect()
    }

    /// Redeems a scanned `vesper-pair://v1?data=...` URI, persists the device token in Keychain,
    /// and establishes a pinned-TLS connection.
    public func pair(uri: String, deviceName: String) async throws {
        lastError = nil
        let payload = try CompanionPairingPayload.decode(uri: uri)
        state = .connecting

        let probe = probeOverride ?? CompanionEndpointResolver.makeHealthProbe(fingerprintSHA256: payload.certSHA256)
        guard let endpoint = await CompanionEndpointResolver.resolve(
            lanHosts: payload.lanHosts,
            tailscaleHosts: payload.tailscaleHosts,
            port: payload.port,
            bonjourLANHosts: bonjour.currentHosts,
            probe: probe
        ) else {
            let msg = ccCompPairUnreachableMessage(hostName: payload.name)
            state = .unpaired
            lastError = msg
            throw CompanionPairingError.pairingFailed(msg)
        }

        let pairSpec = ccCompBuildPairRequest(code: payload.code, deviceName: deviceName)
        guard let pairURL = URL(string: pairSpec.path, relativeTo: endpoint.url)?.absoluteURL else {
            throw CompanionPairingError.invalidURI
        }
        let session = pairSessionFactory?(payload.certSHA256)
            ?? CompanionTLSPinning.makePinnedSession(fingerprintSHA256: payload.certSHA256)
        defer { session.finishTasksAndInvalidate() }
        var req = URLRequest(url: pairURL, timeoutInterval: TimeInterval(pairSpec.timeoutSecs))
        req.httpMethod = pairSpec.method
        req.setValue(pairSpec.contentType, forHTTPHeaderField: "Content-Type")
        req.setValue(pairSpec.accept, forHTTPHeaderField: "Accept")
        req.httpBody = Data(pairSpec.bodyJson.utf8)

        let (data, response) = try await session.data(for: req)
        guard let http = response as? HTTPURLResponse else {
            throw CompanionPairingError.pairingFailed("Unexpected response from Mac.")
        }
        guard (200..<300).contains(http.statusCode) else {
            let msg = APIClient.errorMessage(status: http.statusCode, body: data)
            state = .unpaired
            lastError = msg
            throw CompanionPairingError.pairingFailed(msg)
        }

        let pairResp = try JSONDecoder().decode(CompanionPairResponse.self, from: data)
        let host = CompanionPairedHost(
            deviceId: pairResp.deviceId,
            deviceName: pairResp.deviceName,
            hostName: ccCompResolvePairedHostName(responseHostName: pairResp.hostName, payloadName: payload.name),
            port: payload.port,
            certSHA256: payload.certSHA256,
            lanHosts: payload.lanHosts,
            tailscaleHosts: payload.tailscaleHosts,
            bonjourService: payload.bonjourService
        )
        try store.saveToken(pairResp.deviceToken)
        try store.saveHost(host)
        pairedHost = host
        bonjour.start(serviceType: host.bonjourService)
        activateConnection(host: host, token: pairResp.deviceToken, endpoint: endpoint)
    }

    /// Re-resolves the best reachable transport (LAN first, then Tailscale) and rebuilds the
    /// pinned-TLS `APIClient` and SSE `EventStream`.
    public func reconnect() async {
        guard !isReconnecting else { return }
        isReconnecting = true
        defer { isReconnecting = false }
        failoverTask?.cancel()
        failoverTask = nil

        guard let host = store.loadHost(), let token = store.loadToken() else {
            state = .unpaired
            return
        }
        pairedHost = host
        state = .connecting
        lastError = nil

        let probe = makeHealthProbe(for: host)
        guard let endpoint = await CompanionEndpointResolver.resolve(
            lanHosts: host.lanHosts,
            tailscaleHosts: host.tailscaleHosts,
            port: host.port,
            bonjourLANHosts: bonjour.currentHosts,
            probe: probe
        ) else {
            guard store.loadHost() != nil, store.loadToken() != nil else { return }
            eventStream?.stop()
            eventStream = nil
            invalidateActiveSessions()
            apiClient = nil
            let msg = ccCompReconnectUnreachableMessage(hostName: host.hostName)
            lastError = msg
            state = .unreachable(msg)
            return
        }

        guard store.loadHost() != nil, store.loadToken() != nil else { return }
        activateConnection(host: host, token: token, endpoint: endpoint)
    }

    /// Triggers a refresh across active views when the app returns to the foreground,
    /// verifies the active endpoint is still reachable (failing over LAN ↔ Tailscale if not),
    /// and retries any queued offline changes if connected.
    public func notifyForeground() {
        guard case .connected(_, let currentURL) = state, let host = pairedHost else { return }
        eventVersion += 1
        foregroundProbeTask?.cancel()
        foregroundProbeTask = Task { @MainActor [weak self] in
            guard let self else { return }
            defer { self.foregroundProbeTask = nil }
            let healthy = await self.makeHealthProbe(for: host)(currentURL)
            guard !Task.isCancelled else { return }
            switch ccCompForegroundProbeDecision(
                healthy: healthy,
                pendingOfflineCount: Int64(self.offlineQueue.pendingCount),
                isFlushing: self.offlineQueue.isFlushing
            ) {
            case .reconnect:
                await self.reconnect()
            case .flushOfflineQueue:
                _ = await self.syncOfflineQueueNow()
            case .noAction:
                break
            }
        }
    }

    /// Replays all queued offline edits against the connected Mac and invalidates affected cached queries.
    @discardableResult
    public func syncOfflineQueueNow() async -> Int {
        guard let client = apiClient else { return 0 }
        let flushed = await offlineQueue.flush(using: client)
        if flushed > 0 {
            queryStore.invalidate(
                QueryInvalidation(prefixes: ccCompOfflineSyncInvalidationPrefixes())
            )
            eventVersion += 1
        }
        return flushed
    }

    /// Clears saved credentials and returns to `.unpaired`.
    public func unpair() {
        failoverTask?.cancel()
        failoverTask = nil
        foregroundProbeTask?.cancel()
        foregroundProbeTask = nil
        eventStream?.stop()
        eventStream = nil
        invalidateActiveSessions()
        apiClient = nil
        bonjour.stop()
        try? store.deleteToken()
        try? store.deleteHost()
        pairedHost = nil
        lastError = nil
        lastEvent = nil
        queryStore.setClient(nil)
        queryStore.clearSnapshotCache()
        offlineQueue.clearAll()
        state = .unpaired
    }

    private func makeHealthProbe(for host: CompanionPairedHost) -> CompanionEndpointResolver.HealthProbe {
        probeOverride ?? CompanionEndpointResolver.makeHealthProbe(fingerprintSHA256: host.certSHA256)
    }

    private func invalidateActiveSessions() {
        for session in activeSessions {
            session.invalidateAndCancel()
        }
        activeSessions.removeAll()
    }

    private func scheduleDisconnectFailover() {
        guard ccCompShouldScheduleDisconnectFailover(
            isConnected: state.isConnected,
            hasPairedHost: pairedHost != nil,
            isReconnecting: isReconnecting,
            hasFailoverTask: failoverTask != nil
        ) else { return }
        let delay = disconnectFailoverDelay
        failoverTask = Task { @MainActor [weak self] in
            try? await Task.sleep(for: delay)
            guard let self, !Task.isCancelled else { return }
            self.failoverTask = nil
            guard case .connected(_, let currentURL) = self.state,
                  let host = self.pairedHost,
                  !self.isReconnecting
            else { return }
            let healthy = await self.makeHealthProbe(for: host)(currentURL)
            guard !Task.isCancelled else { return }
            if !healthy {
                await self.reconnect()
            }
        }
    }

    private func activateConnection(
        host: CompanionPairedHost,
        token: String,
        endpoint: CompanionCandidateEndpoint
    ) {
        failoverTask?.cancel()
        failoverTask = nil
        let timeouts = ccCompConnectionSessionTimeouts()
        let apiSession = CompanionTLSPinning.makePinnedSession(
            fingerprintSHA256: host.certSHA256,
            timeoutForRequest: TimeInterval(timeouts.apiRequestSecs),
            timeoutForResource: TimeInterval(timeouts.apiResourceSecs)
        )
        var sessions: [URLSession] = [apiSession]
        let connector: SSEConnector
        if let sseConnectorOverride {
            connector = sseConnectorOverride
        } else {
            let sseSession = CompanionTLSPinning.makePinnedSession(
                fingerprintSHA256: host.certSHA256,
                timeoutForRequest: TimeInterval(timeouts.sseRequestSecs),
                timeoutForResource: TimeInterval(timeouts.sseResourceSecs)
            )
            sessions.append(sseSession)
            connector = SSE.urlSessionConnector(session: sseSession)
        }
        let client = APIClient(
            baseURL: endpoint.url,
            auth: .bearer(token),
            transport: APIClient.transport(session: apiSession)
        )
        let stream = EventStream(
            reconnectDelay: .seconds(timeouts.sseReconnectDelaySecs),
            connector: connector
        )
        stream.onServerEvent = { [weak self] event in
            guard let self else { return }
            self.lastEvent = event
            self.queryStore.handle(event)
            self.eventVersion += 1
        }
        stream.onReconnect = { [weak self] in
            guard let self else { return }
            self.failoverTask?.cancel()
            self.failoverTask = nil
            self.queryStore.invalidate(QueryInvalidation(prefixes: [[]]))
            self.eventVersion += 1
            Task { @MainActor [weak self] in
                _ = await self?.syncOfflineQueueNow()
            }
        }
        stream.onDisconnect = { [weak self] _ in
            self?.scheduleDisconnectFailover()
        }
        eventStream?.stop()
        invalidateActiveSessions()
        activeSessions = sessions
        apiClient = client
        queryStore.setClient(client, namespace: host.deviceId)
        eventStream = stream
        stream.start(client: client)
        state = .connected(endpoint.transport, endpoint.url)
        Task { @MainActor [weak self] in
            _ = await self?.syncOfflineQueueNow()
        }
    }
}
