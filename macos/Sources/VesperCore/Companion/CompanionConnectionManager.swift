import Foundation
import Observation
import VesperClient

/// Coordinates pairing, TLS pinning, automatic LAN ↔ Tailscale failover, and live SSE updates
/// for the iPhone companion app, backed by the unified Rust `CrClientRuntime` (`VesperStore`).
@MainActor
@Observable
public final class CompanionConnectionManager {
    public private(set) var state: CompanionConnectionState = .unpaired
    public private(set) var pairedHost: CompanionPairedHost?
    public private(set) var apiClient: APIClient?
    public private(set) var eventStream: EventStream?
    public private(set) var lastError: String?
    /// Monotonically incremented on every SSE event from the Mac (and on foreground resume).
    public private(set) var eventVersion: Int = 0
    public private(set) var lastEvent: ServerEvent?
    /// Unified Rust-backed client store owning Server Profiles, SQLite cache, and offline queue.
    public let vesperStore: VesperStore
    /// Local SQLite-backed read cache shared with `vesperStore`.
    public var queryStore: QueryStore { vesperStore.queryStore }
    /// Durable queue of offline Quick Captures and chat drafts shared with `vesperStore`.
    public var offlineQueue: OfflineActionQueue { vesperStore.offlineQueue }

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
        self.vesperStore = VesperStore(
            storageDirectory: baseCacheDir,
            namespace: ns,
            legacyOfflineQueueURL: baseCacheDir.appendingPathComponent("offline-queue.json")
        )
        let initialPhase = ccCompInitialConnectionPhase(hasHost: loadedHost != nil, hasToken: store.loadToken() != nil)
        if let host = loadedHost, initialPhase == .connecting {
            self.pairedHost = host
            self.state = .connecting
            syncProfile(for: host)
            vesperStore.markConnecting()
        } else {
            self.state = .unpaired
            vesperStore.markUnpaired()
        }
    }

    public func start() async {
        guard let host = store.loadHost(), store.loadToken() != nil else {
            state = .unpaired
            return
        }
        pairedHost = host
        syncProfile(for: host)
        bonjour.start(serviceType: host.bonjourService)
        await reconnect()
    }

    public func pair(uri: String, deviceName: String) async throws {
        lastError = nil
        let payload = try CompanionPairingPayload.decode(uri: uri)
        state = .connecting
        vesperStore.markConnecting()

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
            vesperStore.markUnpaired()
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
            vesperStore.markUnpaired()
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
        syncProfile(for: host)
        bonjour.start(serviceType: host.bonjourService)
        activateConnection(host: host, token: pairResp.deviceToken, endpoint: endpoint)
    }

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
        syncProfile(for: host)
        state = .connecting
        lastError = nil
        vesperStore.markConnecting()
        vesperStore.setBonjourLANHosts(bonjour.currentHosts)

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
            vesperStore.markUnreachable(msg)
            return
        }

        guard store.loadHost() != nil, store.loadToken() != nil else { return }
        activateConnection(host: host, token: token, endpoint: endpoint)
    }

    public func notifyForeground() {
        guard case .connected(_, let currentURL) = state, let host = pairedHost else { return }
        eventVersion += 1
        foregroundProbeTask?.cancel()
        foregroundProbeTask = Task { @MainActor [weak self] in
            guard let self else { return }
            defer { self.foregroundProbeTask = nil }
            let healthy = await self.makeHealthProbe(for: host)(currentURL)
            guard !Task.isCancelled else { return }
            switch self.vesperStore.runtime.foregroundDecision(
                healthy: healthy,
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

    @discardableResult
    public func syncOfflineQueueNow() async -> Int {
        guard let client = apiClient else { return 0 }
        let flushed = await offlineQueue.flush(using: client)
        if flushed > 0 {
            queryStore.invalidate(QueryInvalidation(prefixes: ccCompOfflineSyncInvalidationPrefixes()))
            eventVersion += 1
            vesperStore.refreshState()
        }
        return flushed
    }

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
        if let host = pairedHost {
            _ = try? vesperStore.removeProfile(id: "companion-\(host.deviceId)")
        }
        try? store.deleteToken()
        try? store.deleteHost()
        pairedHost = nil
        lastError = nil
        lastEvent = nil
        vesperStore.markUnpaired()
        state = .unpaired
    }

    private func syncProfile(for host: CompanionPairedHost) {
        let profile = crProfilePairedCompanion(
            deviceId: host.deviceId,
            deviceName: host.deviceName,
            hostName: host.hostName,
            port: UInt16(clamping: host.port),
            tlsPinSha256: host.certSHA256,
            lanHosts: host.lanHosts,
            tailscaleHosts: host.tailscaleHosts,
            bonjourService: host.bonjourService
        )
        _ = try? vesperStore.upsertProfile(profile, setActive: true)
    }

    private func makeHealthProbe(for host: CompanionPairedHost) -> CompanionEndpointResolver.HealthProbe {
        probeOverride ?? CompanionEndpointResolver.makeHealthProbe(fingerprintSHA256: host.certSHA256)
    }

    private func invalidateActiveSessions() {
        for session in activeSessions { session.invalidateAndCancel() }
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
            if !healthy { await self.reconnect() }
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
        let client = APIClient(baseURL: endpoint.url, auth: .bearer(token), transport: APIClient.transport(session: apiSession))
        let stream = EventStream(reconnectDelay: .seconds(timeouts.sseReconnectDelaySecs), connector: connector)
        stream.onServerEvent = { [weak self] event in
            guard let self else { return }
            self.lastEvent = event
            self.vesperStore.handleServerEvent(event)
            self.eventVersion += 1
        }
        stream.onReconnect = { [weak self] in
            guard let self else { return }
            self.failoverTask?.cancel()
            self.failoverTask = nil
            self.queryStore.invalidate(QueryInvalidation(prefixes: [[]]))
            self.eventVersion += 1
            Task { @MainActor [weak self] in _ = await self?.syncOfflineQueueNow() }
        }
        stream.onDisconnect = { [weak self] _ in self?.scheduleDisconnectFailover() }
        eventStream?.stop()
        invalidateActiveSessions()
        activeSessions = sessions
        apiClient = client
        let transport: ServerTransportKind = endpoint.transport == .lan ? .lan : .tailscale
        vesperStore.activateConnection(client: client, endpointURL: endpoint.url, transport: transport, namespace: host.deviceId)
        eventStream = stream
        stream.start(client: client)
        state = .connected(endpoint.transport, endpoint.url)
        Task { @MainActor [weak self] in _ = await self?.syncOfflineQueueNow() }
    }
}
