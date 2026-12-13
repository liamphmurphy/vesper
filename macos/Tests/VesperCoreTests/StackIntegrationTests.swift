import XCTest
@testable import VesperCore

/// Starts the real bundled stack. Opt-in: `VESPER_STACK_IT=1 swift test --filter StackIntegrationTests`.
/// Needs `macos/staged` populated (bin/vesper rebuilt with the sign-in-code change, postgres, web).
@MainActor
final class StackIntegrationTests: XCTestCase {
    func testStartSignInInboxStop() async throws {
        try XCTSkipUnless(ProcessInfo.processInfo.environment["VESPER_STACK_IT"] == "1", "set VESPER_STACK_IT=1 to run")

        // <repo>/macos/Tests/VesperCoreTests/StackIntegrationTests.swift
        let repo = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        let resources = repo.appendingPathComponent("macos/staged", isDirectory: true)
        let dataDir = URL(fileURLWithPath: "/tmp").appendingPathComponent("vesper-it-\(UUID().uuidString.prefix(8))", isDirectory: true)
        try FileManager.default.createDirectory(at: dataDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dataDir) }

        var env = ProcessInfo.processInfo.environment
        env["VESPER_RESOURCES_DIR"] = resources.path
        env["VESPER_APP_DISABLE_RUNNER"] = "1"
        let testKey = Data((0..<32).map { UInt8($0 &* 7 &+ 1) }).base64EncodedString()
        let port = 18_000 + Int.random(in: 0..<1_000)
        let stack = StackController(
            dataDirectory: dataDir,
            options: StackOptions(port: port, secretsKey: { testKey }, environment: env, startupTimeout: .seconds(60))
        )

        await stack.start()
        let failure = stack.startError ?? ""
        let session = try XCTUnwrap(stack.session, "stack didn't sign in: \(stack.health.title) / \(failure)\n\(stack.recentLogTail(maxBytes: 4000))")
        XCTAssertEqual(session.baseURL.port, port)
        XCTAssertFalse(session.sessionToken.isEmpty)
        XCTAssertTrue(stack.isProcessRunning)

        var request = URLRequest(url: session.baseURL.appendingPathComponent("api/v1/inbox"))
        request.setValue("\(StackSession.cookieName)=\(session.sessionToken)", forHTTPHeaderField: "Cookie")
        let (_, response) = try await URLSession(configuration: .ephemeral).data(for: request)
        XCTAssertEqual((response as? HTTPURLResponse)?.statusCode, 200)

        // Typed API decoding through the app's client, plus a health poll.
        let client = try XCTUnwrap(stack.makeAPIClient())
        _ = try await client.send(API.getBootstrap())
        _ = try await client.send(API.listInbox())
        await stack.pollOnce()

        // The sign-in code never reaches the log.
        let log = stack.recentLogTail()
        XCTAssertFalse(log.contains("VESPER_SIGN_IN_CODE"))

        await stack.stop()
        XCTAssertFalse(stack.isProcessRunning)
        XCTAssertNil(stack.session)
        XCTAssertEqual(stack.health.phase, .stopped)
    }

    /// Drives a live `vesper serve` (`RUNNER_BACKEND=fake` loopback runner, `fake-harness`) over real HTTP + /events SSE.
    /// Opt-in via `scripts/e2e-live-stack.sh` (sets `VESPER_LIVE_API_URL`, run in CI on macos-26).
    func testLiveServerAndFakeHarnessEndToEnd() async throws {
        let env = ProcessInfo.processInfo.environment
        guard let rawURL = env["VESPER_LIVE_API_URL"], let baseURL = URL(string: rawURL) else {
            throw XCTSkip("set VESPER_LIVE_API_URL to run live server + fake-harness E2E")
        }
        let client = APIClient(baseURL: baseURL, sessionToken: env["VESPER_LIVE_SESSION_TOKEN"] ?? "")
        _ = try await client.send(API.getBootstrap())
        _ = try await client.send(API.listInbox())

        var events: [ServerEvent] = []
        let stream = EventStream(reconnectDelay: .milliseconds(200))
        stream.onServerEvent = { events.append($0) }
        stream.start(client: client)
        defer { stream.stop() }
        try await Task.sleep(for: .milliseconds(250))

        let created = try await client.send(API.createChat(body: API.NewChat(
            message: API.NewChatMessage(body: "Ping live fake-harness"),
            title: "Swift Live E2E"
        )))
        let deadline = Date().addingTimeInterval(30)
        var settled = created
        while Date() < deadline {
            settled = try await client.send(API.getChat(id: created.id))
            if settled.state == .idle || settled.state == .failed { break }
            try await Task.sleep(for: .milliseconds(200))
        }
        XCTAssertEqual(settled.state, .idle, "chat turn failed: \(settled.error ?? "unknown")")

        let messages = try await client.send(API.listChatMessages(id: created.id)).messages
        XCTAssertTrue(messages.contains(where: { $0.role.rawValue == "assistant" && !$0.bodyMd.isEmpty }))
        XCTAssertTrue(events.contains(where: { $0.type == "chat.updated" || $0.type == "chat.delta" }), "expected /events SSE frame, got \(events.map(\.type))")
    }
}
