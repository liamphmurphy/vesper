import XCTest
@testable import VesperCore

private struct SnapshotPayload: Codable, Sendable, Equatable {
    var title: String
    var version: Int
}

private struct FakeChat: Codable, Sendable, Equatable {
    var id: String
    var title: String
    var temporary: Bool
}

private struct FakeChatList: Codable, Sendable, Equatable {
    var chats: [FakeChat]
}

private final class CacheStubServer: @unchecked Sendable {
    private let lock = NSLock()
    private var responses: [String: (Int, Data)] = [:]
    private var postedPaths: [String] = []
    private var failOffline = false

    func setOffline(_ offline: Bool) {
        lock.withLock { failOffline = offline }
    }

    func answerJSON(_ path: String, _ obj: Any, status: Int = 200) {
        let data = try! JSONSerialization.data(withJSONObject: obj)
        lock.withLock { responses[path] = (status, data) }
    }

    func recordedPosts() -> [String] {
        lock.withLock { postedPaths }
    }

    var client: APIClient {
        APIClient(baseURL: URL(string: "http://localhost:8080")!, sessionToken: "tok") { [self] request in
            if lock.withLock({ failOffline }) {
                throw URLError(.notConnectedToInternet)
            }
            let path = request.url!.path
            if request.httpMethod != "GET" {
                lock.withLock { postedPaths.append(path) }
            }
            let (status, data) = lock.withLock {
                responses[path] ?? (200, Data("{}".utf8))
            }
            return (data, HTTPURLResponse(url: request.url!, statusCode: status, httpVersion: nil, headerFields: nil)!)
        }
    }
}

@MainActor
final class QuerySnapshotCacheTests: XCTestCase {
    private func tempDir() -> URL {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("vesper-cache-\(UUID().uuidString)", isDirectory: true)
        try? FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        addTeardownBlock { try? FileManager.default.removeItem(at: url) }
        return url
    }

    func testColdStartHydratesFromSQLiteAndReconcilesSilently() async throws {
        let dbURL = tempDir().appendingPathComponent("snapshots.sqlite")
        let req = APIRequest<SnapshotPayload>(
            method: "GET",
            template: "/knowledge/pages/{id}",
            path: "/api/v1/knowledge/pages/p1",
            decode: .json
        )
        let server = CacheStubServer()
        server.answerJSON("/api/v1/knowledge/pages/p1", ["title": "Architecture", "version": 1])

        // Warm run: fetch from server and persist to SQLite.
        let cache1 = try XCTUnwrap(QuerySnapshotCache(databaseURL: dbURL, namespace: "local"))
        let store1 = QueryStore(client: server.client, snapshotCache: cache1)
        let entry1 = await store1.refetch(req)
        XCTAssertEqual(entry1.data, SnapshotPayload(title: "Architecture", version: 1))
        XCTAssertFalse(entry1.isFromCache)
        // Allow detached SQLite write to settle.
        for _ in 0..<40 where !cache1.hasAnyEntries {
            try? await Task.sleep(for: .milliseconds(10))
        }
        XCTAssertTrue(cache1.hasAnyEntries)

        // Cold launch: no client yet, open fresh QueryStore against same SQLite file.
        let cache2 = try XCTUnwrap(QuerySnapshotCache(databaseURL: dbURL, namespace: "local"))
        let store2 = QueryStore(client: nil, snapshotCache: cache2)
        XCTAssertTrue(store2.hasSnapshotData)
        store2.observe(req)
        let hydrated = store2.entry(req)
        XCTAssertEqual(hydrated.data, SnapshotPayload(title: "Architecture", version: 1))
        XCTAssertTrue(hydrated.isFromCache)

        // Server now has v2; connecting keeps v1 painted while reconciling to v2 silently.
        server.answerJSON("/api/v1/knowledge/pages/p1", ["title": "Architecture", "version": 2])
        store2.setClient(server.client, namespace: "local")
        XCTAssertNotNil(hydrated.data, "Cold-start reconciliation must not wipe painted cached data")
        while let t = hydrated.task { await t.value }
        XCTAssertEqual(hydrated.data, SnapshotPayload(title: "Architecture", version: 2))
        XCTAssertFalse(hydrated.isFromCache)
    }

    func testExcludesSecretsAndTemporaryChatsFromDiskCache() throws {
        let dbURL = tempDir().appendingPathComponent("policy.sqlite")
        let cache = try XCTUnwrap(QuerySnapshotCache(databaseURL: dbURL, namespace: "local"))

        // Sensitive endpoints are strictly refused.
        let secretKey = QueryKey(path: "/api/v1/api-secrets", template: "/api-secrets")
        let mailAcctKey = QueryKey(path: "/api/v1/mail/account", template: "/mail/account")
        let runEventsKey = QueryKey(path: "/api/v1/runs/r1/events", template: "/runs/{id}/events")
        XCTAssertFalse(QueryCachePolicy.isCacheable(method: "GET", key: secretKey))
        XCTAssertFalse(QueryCachePolicy.isCacheable(method: "GET", key: mailAcctKey))
        XCTAssertFalse(QueryCachePolicy.isCacheable(method: "GET", key: runEventsKey))
        XCTAssertFalse(QueryCachePolicy.isCacheable(method: "POST", key: QueryKey(path: "/api/v1/chats", template: "/chats")))

        cache.save(key: secretKey, data: Data("{\"secret\":\"shh\"}".utf8))
        XCTAssertNil(cache.load(key: secretKey))

        // Temporary chat session and its messages are never cached (and previously cached rows are purged).
        let tempMsgKey = QueryKey(path: "/api/v1/chats/temp-1/messages", template: "/chats/{id}/messages")
        let tempChatKey = QueryKey(path: "/api/v1/chats/temp-1", template: "/chats/{id}")
        cache.save(key: tempMsgKey, data: Data("{\"messages\":[{\"body\":\"hi\"}]}".utf8))
        XCTAssertNotNil(cache.load(key: tempMsgKey))
        cache.save(key: tempChatKey, data: Data("{\"id\":\"temp-1\",\"title\":\"Secret\",\"temporary\":true}".utf8))
        XCTAssertNil(cache.load(key: tempChatKey))
        XCTAssertNil(cache.load(key: tempMsgKey), "Discovering temporary=true must purge already cached messages for that chat")

        // Temporary chats are stripped from `/chats` collection snapshots before saving.
        let listKey = QueryKey(path: "/api/v1/chats", template: "/chats")
        let listJSON = Data(#"{"chats":[{"id":"normal-1","title":"Keep","temporary":false},{"id":"temp-2","title":"Drop","temporary":true}]}"#.utf8)
        cache.save(key: listKey, data: listJSON)
        let savedListData = try XCTUnwrap(cache.load(key: listKey)?.data)
        let decodedList = try JSONDecoder().decode(FakeChatList.self, from: savedListData)
        XCTAssertEqual(decodedList.chats.map(\.id), ["normal-1"])
    }

    func testNamespaceIsolation() throws {
        let dbURL = tempDir().appendingPathComponent("ns.sqlite")
        let cache = try XCTUnwrap(QuerySnapshotCache(databaseURL: dbURL, namespace: "mac-a"))
        let key = QueryKey(path: "/api/v1/bootstrap", template: "/bootstrap")
        cache.save(key: key, data: Data("{\"v\":1}".utf8))
        XCTAssertNotNil(cache.load(key: key))

        cache.switchNamespace("mac-b")
        XCTAssertNil(cache.load(key: key))
        XCTAssertFalse(cache.hasAnyEntries)
    }

    func testOfflineActionQueuePersistsRetainsWhenOfflineAndReplaysFIFO() async {
        let queueURL = tempDir().appendingPathComponent("queue.json")
        let q1 = OfflineActionQueue(fileURL: queueURL)
        q1.enqueueQuickCapture(text: "Flight thought #1")
        q1.enqueueChatDraft(chatId: "chat-42", body: "Follow up when landed")
        XCTAssertEqual(q1.pendingCount, 2)

        // Reload from disk across restart.
        let q2 = OfflineActionQueue(fileURL: queueURL)
        XCTAssertEqual(q2.pendingCount, 2)

        // Offline flush keeps items safely queued.
        let server = CacheStubServer()
        server.setOffline(true)
        let sentOffline = await q2.flush(using: server.client)
        XCTAssertEqual(sentOffline, 0)
        XCTAssertEqual(q2.pendingCount, 2)

        // Reconnect replays both items FIFO and empties queue.
        server.setOffline(false)
        server.answerJSON("/api/v1/chats/chat-42/messages", [
            "message": [
                "id": "m1",
                "role": "user",
                "body_md": "Follow up when landed",
                "created_at": "2026-11-29T00:00:00Z",
                "seq": 1,
            ]
        ])
        let sentOnline = await q2.flush(using: server.client)
        XCTAssertEqual(sentOnline, 2)
        XCTAssertEqual(q2.pendingCount, 0)
        XCTAssertEqual(server.recordedPosts(), ["/api/v1/knowledge/capture", "/api/v1/chats/chat-42/messages"])
    }
}
