import Foundation
import XCTest
@testable import VesperCore

final class CompanionTests: XCTestCase {
    func testPairingPayloadURIRoundTrip() throws {
        let fp = String(repeating: "a1", count: 32)
        let payload = CompanionPairingPayload(
            v: 1,
            name: "Liam-MBP",
            port: 8443,
            certSHA256: fp,
            code: "vcp_abc123",
            lanHosts: ["192.168.1.42"],
            tailscaleHosts: ["liam-mbp.tailnet.ts.net", "100.64.0.10"],
            bonjourService: "_vesper._tcp"
        )
        let uri = try payload.encodeURI()
        XCTAssertTrue(uri.hasPrefix("vesper-pair://v1?data="))

        let decoded = try CompanionPairingPayload.decode(uri: uri)
        XCTAssertEqual(decoded, payload)
    }

    func testPairingPayloadRejectsInvalidSchemeAndFingerprint() {
        XCTAssertThrowsError(try CompanionPairingPayload.decode(uri: "https://example.com")) { err in
            XCTAssertEqual(err as? CompanionPairingError, .invalidURI)
        }

        let badFP = CompanionPairingPayload(
            v: 1,
            name: "Mac",
            port: 8443,
            certSHA256: "not-a-sha256",
            code: "vcp_abc",
            lanHosts: ["192.168.1.10"],
            tailscaleHosts: []
        )
        if let uri = try? badFP.encodeURI() {
            XCTAssertThrowsError(try CompanionPairingPayload.decode(uri: uri)) { err in
                XCTAssertEqual(err as? CompanionPairingError, .invalidFingerprint)
            }
        }
    }

    func testEndpointResolverPrefersLANAndFailsOverToTailscale() async {
        // 1. Both reachable -> picks LAN first.
        let lanHit = await CompanionEndpointResolver.resolve(
            lanHosts: ["192.168.1.42"],
            tailscaleHosts: ["mac.tailnet.ts.net", "100.64.0.10"],
            port: 8443,
            bonjourLANHosts: ["192.168.1.50"],
            probe: { url in
                url.host == "192.168.1.50" || url.host == "mac.tailnet.ts.net"
            }
        )
        XCTAssertEqual(lanHit?.transport, .lan)
        XCTAssertEqual(lanHit?.url.absoluteString, "https://192.168.1.50:8443")

        // 2. LAN unreachable -> fails over to Tailscale MagicDNS.
        let tsHit = await CompanionEndpointResolver.resolve(
            lanHosts: ["192.168.1.42"],
            tailscaleHosts: ["mac.tailnet.ts.net", "100.64.0.10"],
            port: 8443,
            probe: { url in
                url.host == "mac.tailnet.ts.net"
            }
        )
        XCTAssertEqual(tsHit?.transport, .tailscale)
        XCTAssertEqual(tsHit?.url.absoluteString, "https://mac.tailnet.ts.net:8443")

        // 3. Neither reachable -> returns nil (Mac sleeping / offline).
        let none = await CompanionEndpointResolver.resolve(
            lanHosts: ["192.168.1.42"],
            tailscaleHosts: ["100.64.0.10"],
            port: 8443,
            probe: { _ in false }
        )
        XCTAssertNil(none)
    }

    func testTLSPinningMatchesSHA256() {
        let fakeDER = Data("vesper-test-cert-der".utf8)
        let fp = CompanionTLSPinning.fingerprintSHA256(of: fakeDER)
        XCTAssertEqual(fp.count, 64)
        XCTAssertTrue(CompanionTLSPinning.matches(derData: fakeDER, expectedHex: fp))
        XCTAssertTrue(CompanionTLSPinning.matches(derData: fakeDER, expectedHex: fp.uppercased()))
        XCTAssertFalse(CompanionTLSPinning.matches(derData: Data("other".utf8), expectedHex: fp))
    }

    func testAPIClientBearerAuthorizationHeader() {
        let client = APIClient(baseURL: URL(string: "https://192.168.1.42:8443")!, auth: .bearer("vcd_secret"))
        var req = URLRequest(url: URL(string: "https://192.168.1.42:8443/api/v1/chats")!)
        client.authorize(&req)
        XCTAssertEqual(req.value(forHTTPHeaderField: "Authorization"), "Bearer vcd_secret")
        XCTAssertNil(req.value(forHTTPHeaderField: "Cookie"))
    }

    @MainActor
    func testConnectionManagerPublishesSSEEventsToEventVersion() async throws {
        final class MemoryStore: CompanionCredentialStore, @unchecked Sendable {
            var token: String? = "vcd_testtoken"
            var host: CompanionPairedHost? = CompanionPairedHost(
                deviceId: "dev-1",
                deviceName: "Test iPhone",
                hostName: "Test-Mac",
                port: 8443,
                certSHA256: String(repeating: "b", count: 64),
                lanHosts: ["192.168.1.42"],
                tailscaleHosts: [],
                bonjourService: "_vesper._tcp"
            )
            func loadToken() -> String? { token }
            func saveToken(_ token: String) throws { self.token = token }
            func deleteToken() throws { token = nil }
            func loadHost() -> CompanionPairedHost? { host }
            func saveHost(_ host: CompanionPairedHost) throws { self.host = host }
            func deleteHost() throws { host = nil }
        }

        let manager = CompanionConnectionManager(
            store: MemoryStore(),
            probeOverride: { _ in true },
            sseConnectorOverride: { _ in
                AsyncThrowingStream { continuation in
                    continuation.yield(#"data: {"type":"chat.updated","ids":["chat-1"]}"#)
                    continuation.finish()
                }
            }
        )
        await manager.reconnect()
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertGreaterThanOrEqual(manager.eventVersion, 1)
        XCTAssertEqual(manager.lastEvent?.type, "chat.updated")
        XCTAssertEqual(manager.lastEvent?.ids, ["chat-1"])
        manager.unpair()
    }

    func testUploadLibraryItemPostsMultipartAndDecodesItem() async throws {
        final class Seen: @unchecked Sendable { var request: URLRequest? }
        let seen = Seen()
        let json = """
        {"id":"item-1","kind":"image","title":"Desk","filename":"desk.jpg","content_type":"image/jpeg","size_bytes":3,"created_at":"2026-11-25T00:00:00Z"}
        """
        let client = APIClient(baseURL: URL(string: "https://192.168.1.42:8443")!, auth: .bearer("vcd_tok")) { req in
            seen.request = req
            return (Data(json.utf8), HTTPURLResponse(url: req.url!, statusCode: 201, httpVersion: nil, headerFields: nil)!)
        }
        let item = try await client.uploadLibraryItem(fileName: "desk.jpg", mime: "image/jpeg", data: Data([0xFF, 0xD8, 0xFF]))
        XCTAssertEqual(item.id, "item-1")
        XCTAssertEqual(item.filename, "desk.jpg")
        XCTAssertEqual(seen.request?.url?.path, "/api/v1/library")
        XCTAssertEqual(seen.request?.value(forHTTPHeaderField: "Authorization"), "Bearer vcd_tok")
        XCTAssertTrue(seen.request?.value(forHTTPHeaderField: "Content-Type")?.hasPrefix("multipart/form-data; boundary=") == true)
    }

    @MainActor
    func testConnectionManagerFailsOverToTailscaleOnStreamDisconnect() async throws {
        final class MemoryStore: CompanionCredentialStore, @unchecked Sendable {
            var token: String? = "vcd_testtoken"
            var host: CompanionPairedHost? = CompanionPairedHost(
                deviceId: "dev-failover-1",
                deviceName: "Test iPhone",
                hostName: "Test-Mac",
                port: 8443,
                certSHA256: String(repeating: "c", count: 64),
                lanHosts: ["192.168.1.42"],
                tailscaleHosts: ["mac.tailnet.ts.net"],
                bonjourService: "_vesper._tcp"
            )
            func loadToken() -> String? { token }
            func saveToken(_ token: String) throws { self.token = token }
            func deleteToken() throws { token = nil }
            func loadHost() -> CompanionPairedHost? { host }
            func saveHost(_ host: CompanionPairedHost) throws { self.host = host }
            func deleteHost() throws { host = nil }
        }

        final class FailoverFixture: @unchecked Sendable {
            private let lock = NSLock()
            private var lanReachable = true
            private var lanContinuation: AsyncThrowingStream<String, Error>.Continuation?
            private var tsContinuation: AsyncThrowingStream<String, Error>.Continuation?

            func setLANReachable(_ value: Bool) {
                lock.withLock { lanReachable = value }
            }

            func isReachable(_ url: URL) -> Bool {
                lock.withLock {
                    if url.host == "192.168.1.42" { return lanReachable }
                    return url.host == "mac.tailnet.ts.net"
                }
            }

            func register(_ host: String?, continuation: AsyncThrowingStream<String, Error>.Continuation) {
                lock.withLock {
                    if host == "192.168.1.42" {
                        lanContinuation = continuation
                    } else if host == "mac.tailnet.ts.net" {
                        tsContinuation = continuation
                    }
                }
            }

            func hasLANStream() -> Bool {
                lock.withLock { lanContinuation != nil }
            }

            func dropLANStream() {
                let c = lock.withLock {
                    let current = lanContinuation
                    lanContinuation = nil
                    return current
                }
                c?.finish(throwing: URLError(.networkConnectionLost))
            }

            func finishAll() {
                let (a, b) = lock.withLock {
                    let pair = (lanContinuation, tsContinuation)
                    lanContinuation = nil
                    tsContinuation = nil
                    return pair
                }
                a?.finish()
                b?.finish()
            }
        }

        let fixture = FailoverFixture()
        let cacheDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("vesper-companion-failover-1-\(UUID().uuidString)", isDirectory: true)
        let manager = CompanionConnectionManager(
            store: MemoryStore(),
            cacheDirectory: cacheDir,
            probeOverride: { url in fixture.isReachable(url) },
            sseConnectorOverride: { req in
                AsyncThrowingStream { continuation in
                    fixture.register(req.url?.host, continuation: continuation)
                }
            },
            disconnectFailoverDelay: .milliseconds(25)
        )

        await manager.reconnect()
        XCTAssertEqual(manager.state, .connected(.lan, URL(string: "https://192.168.1.42:8443")!))

        for _ in 0..<40 {
            if fixture.hasLANStream() { break }
            try await Task.sleep(for: .milliseconds(10))
        }
        XCTAssertTrue(fixture.hasLANStream(), "LAN SSE stream should be established before dropping")

        // Simulate leaving home Wi-Fi: LAN becomes unreachable and the LAN SSE stream drops.
        fixture.setLANReachable(false)
        fixture.dropLANStream()

        for _ in 0..<40 {
            if manager.state == .connected(.tailscale, URL(string: "https://mac.tailnet.ts.net:8443")!) {
                break
            }
            try await Task.sleep(for: .milliseconds(15))
        }

        XCTAssertEqual(manager.state, .connected(.tailscale, URL(string: "https://mac.tailnet.ts.net:8443")!))
        manager.unpair()
        fixture.finishAll()
    }

    @MainActor
    func testConnectionManagerFailsOverToTailscaleOnForegroundProbeFailure() async throws {
        final class MemoryStore: CompanionCredentialStore, @unchecked Sendable {
            var token: String? = "vcd_testtoken"
            var host: CompanionPairedHost? = CompanionPairedHost(
                deviceId: "dev-failover-2",
                deviceName: "Test iPhone",
                hostName: "Test-Mac",
                port: 8443,
                certSHA256: String(repeating: "d", count: 64),
                lanHosts: ["192.168.1.42"],
                tailscaleHosts: ["mac.tailnet.ts.net"],
                bonjourService: "_vesper._tcp"
            )
            func loadToken() -> String? { token }
            func saveToken(_ token: String) throws { self.token = token }
            func deleteToken() throws { token = nil }
            func loadHost() -> CompanionPairedHost? { host }
            func saveHost(_ host: CompanionPairedHost) throws { self.host = host }
            func deleteHost() throws { host = nil }
        }

        final class ProbeState: @unchecked Sendable {
            private let lock = NSLock()
            private var lanReachable = true
            private var continuations: [AsyncThrowingStream<String, Error>.Continuation] = []

            func setLANReachable(_ value: Bool) {
                lock.withLock { lanReachable = value }
            }

            func isReachable(_ url: URL) -> Bool {
                lock.withLock {
                    if url.host == "192.168.1.42" { return lanReachable }
                    return url.host == "mac.tailnet.ts.net"
                }
            }

            func hold(_ c: AsyncThrowingStream<String, Error>.Continuation) {
                lock.withLock { continuations.append(c) }
            }

            func finishAll() {
                let all = lock.withLock {
                    let copy = continuations
                    continuations.removeAll()
                    return copy
                }
                for c in all { c.finish() }
            }
        }

        let probeState = ProbeState()
        let cacheDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("vesper-companion-failover-2-\(UUID().uuidString)", isDirectory: true)
        let manager = CompanionConnectionManager(
            store: MemoryStore(),
            cacheDirectory: cacheDir,
            probeOverride: { url in probeState.isReachable(url) },
            sseConnectorOverride: { _ in
                AsyncThrowingStream { continuation in
                    probeState.hold(continuation)
                }
            },
            disconnectFailoverDelay: .milliseconds(25)
        )

        await manager.reconnect()
        XCTAssertEqual(manager.state, .connected(.lan, URL(string: "https://192.168.1.42:8443")!))

        // App returns to foreground after leaving home Wi-Fi; current LAN endpoint fails health probe.
        probeState.setLANReachable(false)
        manager.notifyForeground()

        for _ in 0..<40 {
            if manager.state == .connected(.tailscale, URL(string: "https://mac.tailnet.ts.net:8443")!) {
                break
            }
            try await Task.sleep(for: .milliseconds(15))
        }

        XCTAssertEqual(manager.state, .connected(.tailscale, URL(string: "https://mac.tailnet.ts.net:8443")!))
        manager.unpair()
        probeState.finishAll()
    }
}
