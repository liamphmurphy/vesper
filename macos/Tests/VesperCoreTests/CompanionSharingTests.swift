import CoreGraphics
import Foundation
import ImageIO
import UniformTypeIdentifiers
import XCTest
@testable import VesperCore

final class CompanionSharingTests: XCTestCase {
    private final class MemoryBacking: CompanionSecureItemBacking, @unchecked Sendable {
        let lock = NSLock()
        var items: [String: Data] = [:]
        var failWrites = false

        func data(forAccount account: String) -> Data? { lock.withLock { items[account] } }

        func setData(_ data: Data, forAccount account: String) throws {
            try lock.withLock {
                if failWrites { throw CompanionKeychainError.osStatus(-34018) }
                items[account] = data
            }
        }

        func removeData(forAccount account: String) throws { _ = lock.withLock { items.removeValue(forKey: account) } }
    }

    private final class InMemoryCompanionStore: CompanionCredentialStore, @unchecked Sendable {
        private let lock = NSLock()
        private var token: String?
        private var host: CompanionPairedHost?

        init(token: String? = nil, host: CompanionPairedHost? = nil) {
            self.token = token
            self.host = host
        }

        func loadToken() -> String? { lock.withLock { token } }
        func saveToken(_ token: String) throws { lock.withLock { self.token = token } }
        func deleteToken() throws { lock.withLock { self.token = nil } }
        func loadHost() -> CompanionPairedHost? { lock.withLock { host } }
        func saveHost(_ host: CompanionPairedHost) throws { lock.withLock { self.host = host } }
        func deleteHost() throws { lock.withLock { self.host = nil } }
    }

    private var suiteName = ""
    private var defaults: UserDefaults!

    override func setUp() {
        super.setUp()
        suiteName = "CompanionSharingTests.\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suiteName)
    }

    override func tearDown() {
        defaults.removePersistentDomain(forName: suiteName)
        super.tearDown()
    }

    private let host = CompanionPairedHost(
        deviceId: "dev-1",
        deviceName: "iPhone",
        hostName: "Studio",
        port: 8443,
        certSHA256: String(repeating: "a", count: 64),
        lanHosts: ["192.168.1.20"],
        tailscaleHosts: ["studio.tail.ts.net"]
    )

    private let hostKey = "vesper.companion.pairedHost"

    // MARK: - Credential store

    func testHostStaysInDefaultsWithoutKeychainHost() throws {
        let backing = MemoryBacking()
        let store = KeychainCompanionStore(backing: backing, hostInKeychain: false, defaults: defaults)
        try store.saveHost(host)
        try store.saveToken("tok")

        XCTAssertNotNil(defaults.data(forKey: hostKey))
        XCTAssertNil(backing.items["paired-host"])
        XCTAssertEqual(store.loadHost(), host)
        XCTAssertEqual(store.loadToken(), "tok")
    }

    func testKeychainHostMigratesFromDefaultsOnFirstLoad() throws {
        defaults.set(try JSONEncoder().encode(host), forKey: hostKey)
        let backing = MemoryBacking()
        let store = KeychainCompanionStore(backing: backing, hostInKeychain: true, defaults: defaults)

        XCTAssertEqual(store.loadHost(), host)
        XCTAssertNil(defaults.data(forKey: hostKey), "the old copy is removed once moved")
        let moved = try XCTUnwrap(backing.items["paired-host"])
        XCTAssertEqual(try JSONDecoder().decode(CompanionPairedHost.self, from: moved), host)

        // A second store over the same Keychain (the share extension) sees it without defaults.
        let extensionSuite = suiteName + ".ext"
        let extensionDefaults = try XCTUnwrap(UserDefaults(suiteName: extensionSuite))
        defer { extensionDefaults.removePersistentDomain(forName: extensionSuite) }
        let other = KeychainCompanionStore(backing: backing, hostInKeychain: true, defaults: extensionDefaults)
        XCTAssertEqual(other.loadHost(), host)
    }

    func testKeychainHostKeepsDefaultsCopyWhenMoveFails() throws {
        defaults.set(try JSONEncoder().encode(host), forKey: hostKey)
        let backing = MemoryBacking()
        backing.failWrites = true
        let store = KeychainCompanionStore(backing: backing, hostInKeychain: true, defaults: defaults)

        XCTAssertEqual(store.loadHost(), host)
        XCTAssertNotNil(defaults.data(forKey: hostKey))
    }

    func testKeychainHostPrefersKeychainAndDeleteClearsBoth() throws {
        let stale = CompanionPairedHost(
            deviceId: "old", deviceName: "iPhone", hostName: "Old", port: 1,
            certSHA256: host.certSHA256, lanHosts: [], tailscaleHosts: ["x"]
        )
        defaults.set(try JSONEncoder().encode(stale), forKey: hostKey)
        let backing = MemoryBacking()
        let store = KeychainCompanionStore(backing: backing, hostInKeychain: true, defaults: defaults)
        try store.saveHost(host)

        XCTAssertEqual(store.loadHost(), host)
        try store.deleteHost()
        XCTAssertNil(store.loadHost())
        XCTAssertNil(defaults.data(forKey: hostKey))
    }

    // MARK: - Direct client

    func testDirectClientNeedsAPairing() async {
        do {
            _ = try await CompanionDirectClient.connect(store: InMemoryCompanionStore(host: host), probe: { _ in true })
            XCTFail("expected notPaired")
        } catch {
            XCTAssertEqual(error as? CompanionDirectClientError, .notPaired)
        }
    }

    func testDirectClientFailsOverToTailscale() async throws {
        let store = InMemoryCompanionStore(token: "tok", host: host)
        let conn = try await CompanionDirectClient.connect(store: store, probe: { url in url.host == "studio.tail.ts.net" })
        defer { conn.invalidate() }
        XCTAssertEqual(conn.endpoint.transport, .tailscale)
        XCTAssertEqual(conn.client.baseURL.absoluteString, "https://studio.tail.ts.net:8443")
        XCTAssertEqual(conn.client.sessionToken, "tok")
    }

    func testDirectConnectionInvalidatesPinnedSession() async throws {
        final class InvalidationSpy: NSObject, URLSessionDelegate, @unchecked Sendable {
            private let lock = NSLock()
            private var _invalidatedCount = 0
            var invalidatedCount: Int { lock.withLock { _invalidatedCount } }
            func urlSession(_ session: URLSession, didBecomeInvalidWithError error: Error?) {
                lock.withLock { _invalidatedCount += 1 }
            }
        }

        let spy = InvalidationSpy()
        let store = InMemoryCompanionStore(token: "tok", host: host)
        let conn = try await CompanionDirectClient.connect(
            store: store,
            probe: { url in url.host == "192.168.1.20" },
            sessionFactory: { _ in
                URLSession(configuration: .ephemeral, delegate: spy, delegateQueue: nil)
            }
        )
        XCTAssertEqual(spy.invalidatedCount, 0)

        conn.invalidate()
        for _ in 0..<40 {
            if spy.invalidatedCount == 1 { break }
            try await Task.sleep(for: .milliseconds(10))
        }
        XCTAssertEqual(spy.invalidatedCount, 1, "CompanionDirectConnection.invalidate() must invalidate its URLSession")
    }

    func testDirectClientReportsUnreachableMac() async {
        do {
            _ = try await CompanionDirectClient.connect(store: InMemoryCompanionStore(token: "tok", host: host), probe: { _ in false })
            XCTFail("expected unreachable")
        } catch {
            XCTAssertEqual(error as? CompanionDirectClientError, .unreachable(hostName: "Studio"))
        }
    }

    // MARK: - Share logic

    func testPrefilledTextAddsLinksNotAlreadyInText() {
        let url = URL(string: "https://example.com/a")!
        XCTAssertEqual(
            CompanionShareLogic.prefilledText(.init(urls: [url, URL(string: "file:///tmp/x.png")!], text: " Worth reading ")),
            "Worth reading\n\nhttps://example.com/a"
        )
        XCTAssertEqual(
            CompanionShareLogic.prefilledText(.init(urls: [url], text: "see https://example.com/a")),
            "see https://example.com/a"
        )
    }

    func testNormalizedTreatsABareLinkAsALink() {
        let shared = CompanionShareLogic.normalized(.init(text: " https://example.com/x \n"))
        XCTAssertEqual(shared.urls, [URL(string: "https://example.com/x")!])
        XCTAssertEqual(shared.text, "")

        let prose = CompanionShareLogic.normalized(.init(urls: [URL(string: "file:///tmp/a")!], text: "read https://example.com"))
        XCTAssertEqual(prose.urls, [])
        XCTAssertEqual(prose.text, "read https://example.com")
    }

    func testSuggestedLinkTitle() {
        let url = URL(string: "https://www.example.com/a")!
        XCTAssertEqual(CompanionShareLogic.suggestedLinkTitle(.init(urls: [url], title: "  A Page ")), "A Page")
        XCTAssertEqual(CompanionShareLogic.suggestedLinkTitle(.init(urls: [url])), "example.com")
        XCTAssertEqual(CompanionShareLogic.suggestedLinkTitle(.init(text: "hi")), "")
    }

    func testSavedLinkRequestFilesALinkNoteInTheInbox() throws {
        let url = URL(string: "https://example.com/post?id=1")!
        let call = try CompanionShareLogic.savedLinkRequest(url: url, title: "A [great] post", comment: " later ").get()
        XCTAssertEqual(call.path, "/api/v1/knowledge/capture")
        XCTAssertEqual(call.body["title"], .string("A [great] post"))
        XCTAssertEqual(call.body["body_md"], .string("[A (great) post](https://example.com/post?id=1)\n\nlater"))
        XCTAssertEqual(call.body["properties"], .object(["url": .string("https://example.com/post?id=1")]))

        let untitled = try CompanionShareLogic.savedLinkRequest(url: url, title: " ", comment: "").get()
        XCTAssertEqual(untitled.body["title"], .string("example.com"))

        XCTAssertThrowsError(try CompanionShareLogic.savedLinkRequest(url: URL(string: "file:///etc/hosts")!, title: "", comment: "").get())
    }

    func testSanitizedUploadFileNamePreservesExtensionAndSanitizesSlashes() {
        // Appends extension from original file name when user omits it.
        XCTAssertEqual(
            ccCompShareSanitizedUploadFilename(
                preferredName: " whiteboard/notes ",
                originalFileName: "photo-20261206-120000.jpg",
                mime: "image/jpeg"
            ),
            "whiteboard-notes.jpg"
        )
        // Preserves non-JPEG extension from original file name.
        XCTAssertEqual(
            ccCompShareSanitizedUploadFilename(
                preferredName: "diagram\\v2",
                originalFileName: "capture.png",
                mime: "image/png"
            ),
            "diagram-v2.png"
        )
        // Does not double-append extension when already present.
        XCTAssertEqual(
            ccCompShareSanitizedUploadFilename(
                preferredName: "receipt.jpeg",
                originalFileName: "photo.jpg",
                mime: "image/jpeg"
            ),
            "receipt.jpeg"
        )
        // Falls back to MIME type when original file name has no extension.
        XCTAssertEqual(
            ccCompShareSanitizedUploadFilename(
                preferredName: "sketch",
                originalFileName: "untitled",
                mime: "image/heic"
            ),
            "sketch.heic"
        )
        // Keeps original filename when preferred name is blank or dots-only.
        XCTAssertEqual(
            ccCompShareSanitizedUploadFilename(
                preferredName: "   ",
                originalFileName: "photo-1.jpg",
                mime: "image/jpeg"
            ),
            "photo-1.jpg"
        )
        XCTAssertEqual(
            ccCompShareSanitizedUploadFilename(
                preferredName: "...",
                originalFileName: "photo-1.jpg",
                mime: "image/jpeg"
            ),
            "photo-1.jpg"
        )
    }

    // MARK: - Image downscaling

    private func pngData(width: Int, height: Int) throws -> Data {
        let ctx = try XCTUnwrap(CGContext(
            data: nil, width: width, height: height, bitsPerComponent: 8, bytesPerRow: 0,
            space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ))
        ctx.setFillColor(CGColor(red: 0.2, green: 0.4, blue: 0.8, alpha: 1))
        ctx.fill(CGRect(x: 0, y: 0, width: width, height: height))
        let image = try XCTUnwrap(ctx.makeImage())
        let out = NSMutableData()
        let dest = try XCTUnwrap(CGImageDestinationCreateWithData(out, UTType.png.identifier as CFString, 1, nil))
        CGImageDestinationAddImage(dest, image, nil)
        XCTAssertTrue(CGImageDestinationFinalize(dest))
        return out as Data
    }

    func testDownscalerCapsTheLongestSideAndEncodesJPEG() throws {
        let prepared = try XCTUnwrap(CompanionImageDownscaler.prepare(data: try pngData(width: 400, height: 200), baseName: "IMG_1.HEIC", maxDimension: 100))
        XCTAssertEqual(prepared.pixelWidth, 100)
        XCTAssertEqual(prepared.pixelHeight, 50)
        XCTAssertEqual(prepared.fileName, "IMG_1.jpg")
        XCTAssertEqual(prepared.mime, "image/jpeg")
        XCTAssertEqual(Array(prepared.data.prefix(2)), [0xFF, 0xD8])
    }

    func testDownscalerDoesNotUpscaleSmallImages() throws {
        let prepared = try XCTUnwrap(CompanionImageDownscaler.prepare(data: try pngData(width: 40, height: 30), baseName: " ", maxDimension: 100))
        XCTAssertEqual(prepared.pixelWidth, 40)
        XCTAssertEqual(prepared.pixelHeight, 30)
        XCTAssertEqual(prepared.fileName, "photo.jpg")
    }

    func testDownscalerRejectsNonImages() {
        XCTAssertNil(CompanionImageDownscaler.prepare(data: Data("not an image".utf8), baseName: "x"))
    }
}
