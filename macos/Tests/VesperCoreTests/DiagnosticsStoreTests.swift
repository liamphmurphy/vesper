import Foundation
import XCTest
@testable import VesperCore

final class DiagnosticsStoreTests: XCTestCase {
    private var dir: URL!
    // 2026-12-05T10:11:12Z
    private let base = Date(timeIntervalSince1970: 1_796_465_472)

    override func setUpWithError() throws {
        dir = FileManager.default.temporaryDirectory.appendingPathComponent("diagnostics-\(UUID().uuidString)")
    }

    override func tearDownWithError() throws {
        try? FileManager.default.removeItem(at: dir)
    }

    /// A store whose clock reads `clock.now`, so a test can move time.
    private func store(_ clock: Clock, maxFiles: Int = 50, maxAge: TimeInterval = 30 * 86_400) -> DiagnosticsStore {
        DiagnosticsStore(directory: dir, maxFiles: maxFiles, maxAge: maxAge, now: { clock.now })
    }

    private final class Clock: @unchecked Sendable {
        var now: Date
        init(_ now: Date) { self.now = now }
    }

    private func payload(_ n: Int) -> Data { Data(#"{"n":\#(n)}"#.utf8) }

    func testFileNameIsTimestampedAndTagged() {
        XCTAssertEqual(DiagnosticsStore.fileName(date: base, kind: .diagnostic), "2026-12-05T10-11-12Z-diagnostic.json")
        XCTAssertEqual(DiagnosticsStore.fileName(date: base, kind: .metric, sequence: 3), "2026-12-05T10-11-12Z-metric-3.json")
    }

    func testParseRoundTripsAndRejectsOtherFiles() {
        let parsed = DiagnosticsStore.parse(fileName: "2026-12-05T10-11-12Z-metric-2.json")
        XCTAssertEqual(parsed?.date, base)
        XCTAssertEqual(parsed?.kind, .metric)
        XCTAssertEqual(DiagnosticsStore.parse(fileName: "2026-12-05T10-11-12Z-diagnostic.json")?.kind, .diagnostic)
        for name in ["notes.json", "2026-12-05T10-11-12Z-crash.json", "2026-12-05T10-11-12Z-metric.txt",
                     "2026-12-05T10-11-12Z-metric-x.json", "2026-12-05T10-11-12Z-metric-1.json",
                     "vesper-diagnostics-2026-12-05T10-11-12Z.json", ".DS_Store"] {
            XCTAssertNil(DiagnosticsStore.parse(fileName: name), name)
        }
    }

    func testSaveWritesFileAndListsNewestFirst() throws {
        let clock = Clock(base)
        let s = store(clock)
        let first = try XCTUnwrap(s.save(payload(1), kind: .diagnostic))
        XCTAssertEqual(first.lastPathComponent, "2026-12-05T10-11-12Z-diagnostic.json")
        XCTAssertEqual(try Data(contentsOf: first), payload(1))
        clock.now = base.addingTimeInterval(60)
        try s.save(payload(2), kind: .metric)
        XCTAssertEqual(s.reports().map(\.fileName),
                       ["2026-12-05T10-12-12Z-metric.json", "2026-12-05T10-11-12Z-diagnostic.json"])
    }

    func testSameSecondGetsASequenceSuffix() throws {
        let s = store(Clock(base))
        try s.save(payload(1), kind: .diagnostic)
        let second = try XCTUnwrap(s.save(payload(2), kind: .diagnostic))
        XCTAssertEqual(second.lastPathComponent, "2026-12-05T10-11-12Z-diagnostic-2.json")
        XCTAssertEqual(s.reports().count, 2)
    }

    func testIdenticalPayloadIsStoredOnce() throws {
        let clock = Clock(base)
        let s = store(clock)
        XCTAssertNotNil(try s.save(payload(1), kind: .diagnostic))
        clock.now = base.addingTimeInterval(3600)
        XCTAssertNil(try s.save(payload(1), kind: .diagnostic))
        // Same bytes as the other kind are a different report.
        XCTAssertNotNil(try s.save(payload(1), kind: .metric))
        XCTAssertEqual(s.reports().count, 2)
    }

    func testPruneKeepsNewestFiles() throws {
        let clock = Clock(base)
        let s = store(clock, maxFiles: 3)
        for n in 0..<5 {
            clock.now = base.addingTimeInterval(TimeInterval(n))
            try s.save(payload(n), kind: .diagnostic)
        }
        let kept = s.reports()
        XCTAssertEqual(kept.count, 3)
        XCTAssertEqual(kept.map(\.date), [4, 3, 2].map { base.addingTimeInterval($0) })
    }

    func testPruneDropsOldFilesAndLeavesOthersAlone() throws {
        let clock = Clock(base)
        let s = store(clock, maxAge: 86_400)
        try s.save(payload(1), kind: .diagnostic)
        let stray = dir.appendingPathComponent("README.txt")
        try Data("keep".utf8).write(to: stray)
        clock.now = base.addingTimeInterval(2 * 86_400)
        try s.save(payload(2), kind: .metric)
        XCTAssertEqual(s.reports().map(\.kind), [.metric])
        XCTAssertTrue(FileManager.default.fileExists(atPath: stray.path))
    }

    func testExportCombinesReportsIntoOneArray() throws {
        let clock = Clock(base)
        let s = store(clock)
        try s.save(payload(1), kind: .diagnostic)
        clock.now = base.addingTimeInterval(1)
        try s.save(Data("not json".utf8), kind: .metric)
        let out = dir.appendingPathComponent("export.json")
        XCTAssertEqual(try s.exportArchive(to: out), 2)
        let entries = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: out)) as? [[String: Any]])
        XCTAssertEqual(entries.map { $0["file"] as? String },
                       ["2026-12-05T10-11-13Z-metric.json", "2026-12-05T10-11-12Z-diagnostic.json"])
        XCTAssertEqual(entries[0]["payload"] as? String, "not json")
        XCTAssertEqual((entries[1]["payload"] as? [String: Any])?["n"] as? Int, 1)
        XCTAssertEqual(entries[1]["kind"] as? String, "diagnostic")
        // The export isn't one of the store's names, so it isn't listed or pruned.
        XCTAssertEqual(s.reports().count, 2)
    }

    func testExportToTemporaryFileIsNilWhenEmpty() throws {
        let s = store(Clock(base))
        XCTAssertNil(try s.exportToTemporaryFile())
        try s.save(payload(1), kind: .diagnostic)
        let url = try XCTUnwrap(s.exportToTemporaryFile())
        defer { try? FileManager.default.removeItem(at: url) }
        XCTAssertEqual(url.lastPathComponent, "vesper-diagnostics-2026-12-05T10-11-12Z.json")
    }

    func testDataDirectoryLayout() {
        let data = URL(fileURLWithPath: "/tmp/vesper-desktop")
        XCTAssertEqual(DiagnosticsStore.directory(inDataDirectory: data).path, "/tmp/vesper-desktop/diagnostics")
    }
}
