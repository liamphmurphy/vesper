import Foundation
import VesperClient

/// A pinned-TLS API client for the paired Mac, resolved once.
public struct CompanionDirectConnection: Sendable {
    public var client: APIClient
    public var host: CompanionPairedHost
    public var endpoint: CompanionCandidateEndpoint
    private let session: URLSession

    init(
        client: APIClient,
        host: CompanionPairedHost,
        endpoint: CompanionCandidateEndpoint,
        session: URLSession
    ) {
        self.client = client
        self.host = host
        self.endpoint = endpoint
        self.session = session
    }

    /// Releases the pinned `URLSession` and its TLS delegate once the caller is done with this connection.
    public func invalidate() {
        session.finishTasksAndInvalidate()
    }
}

public enum CompanionDirectClientError: Error, Equatable, Sendable {
    case notPaired
    case unreachable(hostName: String)

    public var userMessage: String {
        switch self {
        case .notPaired:
            return ccCompDirectErrorMessage(notPaired: true, hostName: nil)
        case .unreachable(let hostName):
            return ccCompDirectErrorMessage(notPaired: false, hostName: hostName)
        }
    }
}

/// Connects to the paired Mac without the app's `CompanionConnectionManager`, for a short-lived
/// process (the share extension) that has no use for Bonjour, the SSE stream or the offline cache.
/// It resolves the endpoint and pins TLS exactly as the manager does, from the same stored pairing.
public enum CompanionDirectClient {
    public typealias SessionFactory = @Sendable (_ fingerprintSHA256: String) -> URLSession

    public static func connect(
        store: CompanionCredentialStore = KeychainCompanionStore(),
        probe: CompanionEndpointResolver.HealthProbe? = nil,
        sessionFactory: SessionFactory? = nil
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
        let session = sessionFactory?(host.certSHA256) ?? makePinnedSession(fingerprintSHA256: host.certSHA256)
        let client = APIClient(
            baseURL: endpoint.url,
            auth: .bearer(token),
            transport: APIClient.transport(session: session)
        )
        return CompanionDirectConnection(
            client: client,
            host: host,
            endpoint: endpoint,
            session: session
        )
    }

    /// The same session limits as the app's API client: uploads from the share sheet can be large.
    public static func makeAPIClient(
        host: CompanionPairedHost,
        token: String,
        endpoint: CompanionCandidateEndpoint
    ) -> APIClient {
        let session = makePinnedSession(fingerprintSHA256: host.certSHA256)
        return APIClient(
            baseURL: endpoint.url,
            auth: .bearer(token),
            transport: APIClient.transport(session: session)
        )
    }

    private static func makePinnedSession(fingerprintSHA256: String) -> URLSession {
        let timeouts = ccCompConnectionSessionTimeouts()
        return CompanionTLSPinning.makePinnedSession(
            fingerprintSHA256: fingerprintSHA256,
            timeoutForRequest: TimeInterval(timeouts.apiRequestSecs),
            timeoutForResource: TimeInterval(timeouts.apiResourceSecs)
        )
    }
}
