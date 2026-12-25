import Foundation
import XCTest
@testable import VesperCore

/// The iPhone reaching a standalone Vesper server by its HTTPS address, with no
/// desktop app involved: sign-in, server-URL pairing payloads and trust policy.
@MainActor
final class CompanionServerSignInTests: XCTestCase {
    final class StubProtocol: URLProtocol {
        nonisolated(unsafe) static var handler: ((URLRequest) throws -> (HTTPURLResponse, Data))?
        nonisolated(unsafe) static var seen: [URLRequest] = []
        static let lock = NSLock()

        override class func canInit(with request: URLRequest) -> Bool { true }
        override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
        override func startLoading() {
            Self.lock.withLock { Self.seen.append(request) }
            guard let handler = Self.handler else {
                client?.urlProtocol(self, didFailWithError: URLError(.unknown))
                return
            }
            do {
                let (response, data) = try handler(request)
                client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
                client?.urlProtocol(self, didLoad: data)
                client?.urlProtocolDidFinishLoading(self)
            } catch {
                client?.urlProtocol(self, didFailWithError: error)
            }
        }
        override func stopLoading() {}
    }

    final class MemoryStore: CompanionCredentialStore, @unchecked Sendable {
        var token: String?
        var host: CompanionPairedHost?
        func loadToken() -> String? { token }
        func saveToken(_ token: String) throws { self.token = token }
        func deleteToken() throws { token = nil }
        func loadHost() -> CompanionPairedHost? { host }
        func saveHost(_ host: CompanionPairedHost) throws { self.host = host }
        func deleteHost() throws { host = nil }
    }

    final class TrustLog: @unchecked Sendable {
        private let lock = NSLock()
        private var items: [CompanionServerTrust] = []
        func append(_ trust: CompanionServerTrust) { lock.withLock { items.append(trust) } }
        var all: [CompanionServerTrust] { lock.withLock { items } }
    }

    /// Records the manager's state from inside its health probe, mid-pairing.
    final class ObservedManager: @unchecked Sendable {
        private let lock = NSLock()
        private var seen: [CompanionConnectionState?] = []
        @MainActor weak var manager: CompanionConnectionManager?
        func record(_ state: CompanionConnectionState?) { lock.withLock { seen.append(state) } }
        var states: [CompanionConnectionState?] { lock.withLock { seen } }
    }

    override func tearDown() {
        StubProtocol.handler = nil
        StubProtocol.lock.withLock { StubProtocol.seen = [] }
        super.tearDown()
    }

    private func makeManager(
        store: MemoryStore,
        probe: @escaping CompanionEndpointResolver.HealthProbe = { _ in true }
    ) -> CompanionConnectionManager {
        let cacheDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("vesper-companion-signin-\(UUID().uuidString)", isDirectory: true)
        let manager = CompanionConnectionManager(
            store: store,
            cacheDirectory: cacheDir,
            probeOverride: probe,
            sseConnectorOverride: { _ in AsyncThrowingStream { $0.finish() } }
        )
        manager.pairSessionFactory = { _ in
            let config = URLSessionConfiguration.ephemeral
            config.protocolClasses = [StubProtocol.self]
            return URLSession(configuration: config)
        }
        return manager
    }

    nonisolated private static func respond(_ req: URLRequest, _ status: Int, _ json: String) -> (HTTPURLResponse, Data) {
        (HTTPURLResponse(url: req.url!, statusCode: status, httpVersion: nil, headerFields: nil)!, Data(json.utf8))
    }

    func testSignInByAddressApprovesAndConnectsOverServerRoute() async throws {
        let store = MemoryStore()
        let manager = makeManager(store: store)
        StubProtocol.handler = { req in
            switch req.url?.path {
            case "/api/v1/cli-auth/start":
                // Behind an ingress the server may build its link from an internal host.
                return Self.respond(req, 201, #"{"session_id":"s1","poll_token":"pt","code":"c1","verify_url":"http://vesper-cp:8000/auth/cli/c1","expires_at":"2026-12-24T00:05:00Z"}"#)
            case "/api/v1/cli-auth/poll/s1":
                XCTAssertEqual(req.value(forHTTPHeaderField: "X-Vesper-Poll-Token"), "pt")
                return Self.respond(req, 200, #"{"status":"approved","device_id":"dev-7","device_name":"Test iPhone","device_token":"vcd_tok","host_name":"vesper.tailnet.ts.net"}"#)
            default:
                return Self.respond(req, 404, "{}")
            }
        }

        var opened: [URL] = []
        var stateWhileAwaitingApproval: CompanionConnectionState?
        try await manager.signIn(serverAddress: "Vesper.Tailnet.ts.net", deviceName: "Test iPhone") {
            opened.append($0)
            stateWhileAwaitingApproval = manager.state
        }

        XCTAssertEqual(opened, [URL(string: "https://vesper.tailnet.ts.net/auth/cli/c1")!])
        // The app shows the sign-in screen only while unpaired; leaving that
        // state before the token arrives tears the screen (and the sign-in) down.
        XCTAssertEqual(stateWhileAwaitingApproval, .unpaired)
        let startBody = StubProtocol.lock.withLock { StubProtocol.seen.first }
        XCTAssertEqual(startBody?.url?.absoluteString, "https://vesper.tailnet.ts.net/api/v1/cli-auth/start")

        XCTAssertEqual(store.token, "vcd_tok")
        let host = try XCTUnwrap(store.host)
        XCTAssertEqual(host.serverURL, "https://vesper.tailnet.ts.net")
        XCTAssertEqual(host.hostName, "vesper.tailnet.ts.net")
        XCTAssertEqual(host.deviceId, "dev-7")
        XCTAssertEqual(host.trust, .system)
        XCTAssertEqual(manager.state, .connected(.server, URL(string: "https://vesper.tailnet.ts.net")!))
        manager.unpair()
    }

    func testSignInDeniedLeavesThePhoneUnpaired() async throws {
        let store = MemoryStore()
        let manager = makeManager(store: store)
        StubProtocol.handler = { req in
            req.url?.path == "/api/v1/cli-auth/start"
                ? Self.respond(req, 201, #"{"session_id":"s1","poll_token":"pt","code":"c1","verify_url":"/auth/cli/c1","expires_at":""}"#)
                : Self.respond(req, 200, #"{"status":"denied"}"#)
        }
        do {
            try await manager.signIn(serverAddress: "https://vesper.tailnet.ts.net", deviceName: "Test iPhone") { _ in }
            XCTFail("a denied sign-in must throw")
        } catch let err as CompanionPairingError {
            XCTAssertTrue(err.userMessage.contains("denied"), err.userMessage)
        }
        XCTAssertNil(store.token)
        XCTAssertEqual(manager.state, .unpaired)
    }

    func testSignInRefusesAddressesThePhoneCannotAuthenticate() async {
        let manager = makeManager(store: MemoryStore())
        for address in ["http://vesper.tailnet.ts.net", "https://vesper.example.com/prefix", ""] {
            do {
                try await manager.signIn(serverAddress: address, deviceName: "Test iPhone") { _ in }
                XCTFail("\(address) must be refused")
            } catch {
                XCTAssertEqual(error as? CompanionPairingError, .invalidServerURL, address)
            }
        }
        XCTAssertTrue(StubProtocol.lock.withLock { StubProtocol.seen.isEmpty }, "nothing is sent to a refused address")
    }

    func testServerPairingPayloadPairsWithSystemTrust() async throws {
        let payload = CompanionPairingPayload(
            v: 1,
            name: "",
            port: 0,
            certSHA256: "",
            code: "vcp_code",
            lanHosts: [],
            tailscaleHosts: [],
            bonjourService: "",
            serverURL: "https://vesper.tailnet.ts.net"
        )
        let decoded = try CompanionPairingPayload.decode(uri: payload.encodeURI())
        XCTAssertEqual(decoded.serverURL, "https://vesper.tailnet.ts.net")
        XCTAssertEqual(decoded.name, "vesper.tailnet.ts.net")

        let store = MemoryStore()
        let observed = ObservedManager()
        let manager = makeManager(store: store) { _ in
            observed.record(await MainActor.run { observed.manager?.state })
            return true
        }
        observed.manager = manager
        let trusts = TrustLog()
        manager.pairSessionFactory = { trust in
            trusts.append(trust)
            let config = URLSessionConfiguration.ephemeral
            config.protocolClasses = [StubProtocol.self]
            return URLSession(configuration: config)
        }
        StubProtocol.handler = { req in
            XCTAssertEqual(req.url?.absoluteString, "https://vesper.tailnet.ts.net/api/v1/companion/pair")
            return Self.respond(req, 201, #"{"device_id":"dev-8","device_name":"Test iPhone","device_token":"vcd_qr","host_name":"vesper.tailnet.ts.net"}"#)
        }
        try await manager.pair(uri: payload.encodeURI(), deviceName: "Test iPhone")
        XCTAssertEqual(trusts.all, [.system])
        XCTAssertEqual(observed.states, [.unpaired], "pairing stays on the pairing screen until it has a token")
        XCTAssertEqual(store.host?.trust, .system)
        XCTAssertEqual(manager.state, .connected(.server, URL(string: "https://vesper.tailnet.ts.net")!))
        manager.unpair()
    }

    func testPairingsSavedBeforeServerURLsStayPinned() throws {
        // Keychain JSON written by earlier builds has no `serverURL` key.
        let legacy = #"{"deviceId":"dev-1","deviceName":"Test iPhone","hostName":"Studio","port":8443,"certSHA256":"\#(String(repeating: "b", count: 64))","lanHosts":["192.168.1.42"],"tailscaleHosts":[],"bonjourService":"_vesper._tcp"}"#
        let host = try JSONDecoder().decode(CompanionPairedHost.self, from: Data(legacy.utf8))
        XCTAssertNil(host.serverURL)
        XCTAssertEqual(host.trust, .pinned(fingerprintSHA256: String(repeating: "b", count: 64)))

        // An empty pin stays pinned (and so fails closed) rather than falling back to system trust.
        var unpinned = host
        unpinned.certSHA256 = ""
        XCTAssertEqual(unpinned.trust, .pinned(fingerprintSHA256: ""))
    }
}
