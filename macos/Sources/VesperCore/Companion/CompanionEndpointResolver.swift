import Foundation
import VesperClient

/// A candidate HTTPS endpoint for reaching the paired server, tagged with its transport.
public struct CompanionCandidateEndpoint: Sendable, Equatable {
    public var url: URL
    public var transport: CompanionTransportKind

    public init(url: URL, transport: CompanionTransportKind) {
        self.url = url
        self.transport = transport
    }
}

/// Resolves the best reachable HTTPS endpoint for a paired server. A standalone
/// server has a single HTTPS address; the desktop app's listener is tried as:
/// 1. Live Bonjour-discovered LAN host (handles DHCP IP changes on home Wi-Fi)
/// 2. Saved LAN hosts from pairing
/// 3. Tailscale MagicDNS / Tailscale IPv4 hosts (when away from home)
public enum CompanionEndpointResolver {
    public typealias HealthProbe = @Sendable (URL) async -> Bool

    /// Builds the deduplicated candidate list in priority order (LAN first, then Tailscale).
    public static func candidates(
        lanHosts: [String],
        tailscaleHosts: [String],
        port: Int,
        bonjourLANHosts: [String] = []
    ) -> [CompanionCandidateEndpoint] {
        apiCompanionCandidates(
            lanHosts: lanHosts,
            tailscaleHosts: tailscaleHosts,
            port: Int64(port),
            bonjourLanHosts: bonjourLANHosts
        ).compactMap { candidate in
            guard let url = URL(string: candidate.url) else { return nil }
            let transport: CompanionTransportKind = switch candidate.transport {
            case .lan: .lan
            case .tailscale: .tailscale
            }
            return CompanionCandidateEndpoint(url: url, transport: transport)
        }
    }

    /// Resolves the endpoint for a stored pairing: a standalone server has one
    /// address, the desktop app's listener has LAN and Tailscale candidates.
    public static func resolve(
        host: CompanionPairedHost,
        bonjourLANHosts: [String] = [],
        probe: HealthProbe
    ) async -> CompanionCandidateEndpoint? {
        if let serverURL = host.serverBaseURL {
            return await resolve(serverURL: serverURL, probe: probe)
        }
        return await resolve(
            lanHosts: host.lanHosts,
            tailscaleHosts: host.tailscaleHosts,
            port: host.port,
            bonjourLANHosts: bonjourLANHosts,
            probe: probe
        )
    }

    /// A standalone server is reachable at its HTTPS origin or not at all.
    public static func resolve(serverURL: URL, probe: HealthProbe) async -> CompanionCandidateEndpoint? {
        guard !Task.isCancelled, await probe(serverURL) else { return nil }
        return CompanionCandidateEndpoint(url: serverURL, transport: .server)
    }

    /// Probes candidates in priority order (LAN first, then Tailscale) and returns the first
    /// endpoint whose `/api/v1/health` responds 2xx.
    public static func resolve(
        lanHosts: [String],
        tailscaleHosts: [String],
        port: Int,
        bonjourLANHosts: [String] = [],
        probe: HealthProbe
    ) async -> CompanionCandidateEndpoint? {
        let list = candidates(
            lanHosts: lanHosts,
            tailscaleHosts: tailscaleHosts,
            port: port,
            bonjourLANHosts: bonjourLANHosts
        )
        for candidate in list {
            if Task.isCancelled { return nil }
            if await probe(candidate.url) {
                return candidate
            }
        }
        return nil
    }

    /// Default pinned-TLS health probe with a tight 2-second timeout so LAN→Tailscale failover
    /// feels instantaneous when leaving home Wi-Fi.
    public static func makeHealthProbe(fingerprintSHA256: String, timeout: TimeInterval = 2.0) -> HealthProbe {
        makeHealthProbe(trust: .pinned(fingerprintSHA256: fingerprintSHA256), timeout: timeout)
    }

    /// A standalone server sits behind the internet or a tailnet rather than
    /// the LAN, so callers give it a longer timeout than the 2-second default.
    public static func makeHealthProbe(trust: CompanionServerTrust, timeout: TimeInterval = 2.0) -> HealthProbe {
        makeHealthProbe(timeout: timeout) {
            CompanionTLSPinning.makeSession(
                trust: trust,
                timeoutForRequest: timeout,
                timeoutForResource: timeout
            )
        }
    }

    /// The probe for a stored pairing, with the timeout its route needs.
    public static func makeHealthProbe(for host: CompanionPairedHost) -> HealthProbe {
        makeHealthProbe(trust: host.trust, timeout: host.serverBaseURL == nil ? 2.0 : 8.0)
    }

    static func makeHealthProbe(
        timeout: TimeInterval = 2.0,
        sessionFactory: @escaping @Sendable () -> URLSession
    ) -> HealthProbe {
        return { baseURL in
            guard let url = URL(string: "/api/v1/health", relativeTo: baseURL)?.absoluteURL else { return false }
            let session = sessionFactory()
            defer { session.finishTasksAndInvalidate() }
            var req = URLRequest(url: url, timeoutInterval: timeout)
            req.httpMethod = "GET"
            do {
                let (_, response) = try await session.data(for: req)
                guard let http = response as? HTTPURLResponse else { return false }
                return (200..<300).contains(http.statusCode)
            } catch {
                return false
            }
        }
    }

    static func makeHTTPSURL(host: String, port: Int) -> URL? {
        var comps = URLComponents()
        comps.scheme = "https"
        comps.host = host
        comps.port = port
        return comps.url
    }
}
