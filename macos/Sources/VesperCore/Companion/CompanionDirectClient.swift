import Foundation

/// A pinned-TLS API client for the paired Mac, resolved once.
public struct CompanionDirectConnection: Sendable {
    public var client: APIClient
    public var host: CompanionPairedHost
    public var endpoint: CompanionCandidateEndpoint
}

public enum CompanionDirectClientError: Error, Equatable, Sendable {
    case notPaired
    case unreachable(hostName: String)

    public var userMessage: String {
        switch self {
        case .notPaired:
            return "This iPhone isn't paired with a Mac yet. Open Vesper and scan the pairing code first."
        case .unreachable(let hostName):
            return "Couldn't reach \(hostName) on Wi-Fi or Tailscale. Make sure Vesper is open on your Mac."
        }
    }
}

/// Connects to the paired Mac without the app's `CompanionConnectionManager`, for a short-lived
/// process (the share extension) that has no use for Bonjour, the SSE stream or the offline cache.
/// It resolves the endpoint and pins TLS exactly as the manager does, from the same stored pairing.
public enum CompanionDirectClient {
    public static func connect(
        store: CompanionCredentialStore = KeychainCompanionStore(),
        probe: CompanionEndpointResolver.HealthProbe? = nil
    ) async throws -> CompanionDirectConnection {
        guard let host = store.loadHost(), let token = store.loadToken() else {
            throw CompanionDirectClientError.notPaired
        }
        let healthProbe = probe ?? CompanionEndpointResolver.makeHealthProbe(fingerprintSHA256: host.certSHA256)
        guard let endpoint = await CompanionEndpointResolver.resolve(
            lanHosts: host.lanHosts,
            tailscaleHosts: host.tailscaleHosts,
            port: host.port,
            probe: healthProbe
        ) else {
            throw CompanionDirectClientError.unreachable(hostName: host.hostName)
        }
        return CompanionDirectConnection(
            client: makeAPIClient(host: host, token: token, endpoint: endpoint),
            host: host,
            endpoint: endpoint
        )
    }

    /// The same session limits as the app's API client: uploads from the share sheet can be large.
    public static func makeAPIClient(
        host: CompanionPairedHost,
        token: String,
        endpoint: CompanionCandidateEndpoint
    ) -> APIClient {
        let session = CompanionTLSPinning.makePinnedSession(
            fingerprintSHA256: host.certSHA256,
            timeoutForRequest: 20,
            timeoutForResource: 120
        )
        return APIClient(
            baseURL: endpoint.url,
            auth: .bearer(token),
            transport: APIClient.transport(session: session)
        )
    }
}
