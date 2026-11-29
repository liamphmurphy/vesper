import XCTest
@testable import VesperCore

/// The chat page folds run events inside view bodies, so timestamp parsing and finished-turn
/// folds must be cheap and stable across store updates.
final class APIDateFastPathTests: XCTestCase {
    /// The formatter path `APIDate.parse` used for everything before the fast path.
    private func formatterParse(_ string: String) -> Date? {
        let fractional = ISO8601DateFormatter()
        fractional.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        let whole = ISO8601DateFormatter()
        whole.formatOptions = [.withInternetDateTime]
        let trimmed = APIDate.trimFraction(string)
        return fractional.date(from: trimmed) ?? whole.date(from: trimmed)
    }

    func testFastPathMatchesFormatterForGoLayouts() {
        var rng = SystemRandomNumberGenerator()
        let fractions = ["", ".5", ".12", ".123", ".123456", ".123456789", ".000000001"]
        let zones = ["Z", "+00:00", "-08:00", "+05:30", "+14:00", "-12:00"]
        for _ in 0..<2_000 {
            let epoch = Int.random(in: 0...4_102_444_800, using: &rng) // 1970…2100
            let base = Date(timeIntervalSince1970: TimeInterval(epoch))
            let zone = zones.randomElement(using: &rng)!
            let f = ISO8601DateFormatter()
            f.formatOptions = [.withInternetDateTime]
            f.timeZone = zone == "Z" ? TimeZone(identifier: "UTC") : TimeZone(secondsFromGMT: Self.offset(zone))
            var stamp = f.string(from: base)
            // The formatter writes "Z" for UTC; Go may write "+00:00" too.
            if zone == "+00:00" { stamp = String(stamp.dropLast()) + zone }
            let fraction = fractions.randomElement(using: &rng)!
            let dateEnd = stamp.index(stamp.startIndex, offsetBy: 19)
            let input = String(stamp[..<dateEnd]) + fraction + stamp[dateEnd...]

            let fast = APIDate.parseRFC3339(input)
            let reference = formatterParse(input)
            XCTAssertNotNil(fast, input)
            XCTAssertNotNil(reference, input)
            if let fast, let reference {
                XCTAssertEqual(fast.timeIntervalSince1970, reference.timeIntervalSince1970, accuracy: 1e-6, input)
            }
        }
    }

    func testCalendarEdges() {
        for input in ["2024-02-29T23:59:59Z", "2000-02-29T00:00:00Z", "1970-01-01T00:00:00Z", "2026-12-31T23:59:59.999Z", "2026-01-01T00:30:00+01:00"] {
            XCTAssertEqual(APIDate.parseRFC3339(input)?.timeIntervalSince1970, formatterParse(input)?.timeIntervalSince1970, input)
        }
    }

    func testFastPathDefersEverythingElseToTheFormatter() {
        for input in ["2026-02-30T00:00:00Z", "2023-02-29T00:00:00Z", "2026-11-07T12:00:60Z", "2026-11-07 12:00:00Z",
                      "2026-11-07t12:00:00z", "2026-11-07T12:00:00", "2026-11-07T12:00:00.Z", "2026-11-07T12:00:00+0800",
                      "2026-11-07T12:00:00Zjunk", "2026-13-07T12:00:00Z", "yesterday", ""] {
            XCTAssertNil(APIDate.parseRFC3339(input), input)
        }
        // Still parsed, via the formatter.
        XCTAssertEqual(APIDate.parse("2026-11-07t12:00:00z")?.timeIntervalSince1970, formatterParse("2026-11-07t12:00:00z")?.timeIntervalSince1970)
    }

    /// The bug: 1,000 run events cost ~40 ms of formatter parsing per fold. Generous bound so a
    /// debug build on a loaded VM passes; the formatter path takes ~10× longer than this.
    func testParsingAThousandEventsIsCheap() {
        let stamps = (0..<1_000).map { i in String(format: "2026-11-29T04:%02d:%02d.%09dZ", (i / 60) % 60, i % 60, i * 1_000_003 % 1_000_000_000) }
        let start = Date()
        for _ in 0..<10 { for s in stamps { _ = APIDate.epoch(s) } }
        XCTAssertLessThan(Date().timeIntervalSince(start), 0.04, "10,000 parses should take well under 40 ms")
    }

    private static func offset(_ zone: String) -> Int {
        let sign = zone.hasPrefix("-") ? -1 : 1
        let parts = zone.dropFirst().split(separator: ":").compactMap { Int($0) }
        return sign * (parts[0] * 3600 + parts[1] * 60)
    }
}

@MainActor
final class ChatFinishedTurnMemoTests: XCTestCase {
    private func event(_ seq: Int, _ at: String, tool: String = "Read") -> API.RunEvent {
        API.RunEvent(at: at, payload: ["tool": .string(tool), "id": .string("t\(seq)"), "input": .object(["file_path": .string("/a/\(seq).swift")])], seq: seq, type: .toolCall)
    }

    private let since = "2026-11-29T05:00:00Z"
    private let until = "2026-11-29T05:01:00Z"

    func testMatchesUnmemoizedFold() {
        let memo = ChatFinishedTurnMemo()
        let events = [event(1, "2026-11-29T05:00:05Z"), event(2, "2026-11-29T05:00:10Z")]
        let memoized = ChatTurnActivity.finishedTurn(runId: "r", events: events, outcome: .done, since: since, until: until, memo: memo)
        let direct = ChatTurnActivity.finishedTurn(events: events.map(ChatRunEvent.init), outcome: .done, since: since, until: until)
        XCTAssertEqual(memoized, direct)
        XCTAssertEqual(direct.toolCallCount, 2)
    }

    /// A chat's turns share one run, so a later turn's events refetch the list every past turn reads.
    func testEventsOutsideTheWindowKeepTheCachedFold() {
        let memo = ChatFinishedTurnMemo()
        var events = [event(1, "2026-11-29T05:00:05Z"), event(2, "2026-11-29T05:00:10Z")]
        _ = ChatTurnActivity.finishedTurn(runId: "r", events: events, outcome: .done, since: since, until: until, memo: memo)
        events.append(event(3, "2026-11-29T05:02:00Z"))
        events.append(event(4, "2026-11-29T05:02:01Z"))
        _ = ChatTurnActivity.finishedTurn(runId: "r", events: events, outcome: .done, since: since, until: until, memo: memo)
        XCTAssertEqual(memo.foldCount, 1)
    }

    func testEventsInsideTheWindowRefold() {
        let memo = ChatFinishedTurnMemo()
        var events = [event(1, "2026-11-29T05:00:05Z")]
        let first = ChatTurnActivity.finishedTurn(runId: "r", events: events, outcome: .done, since: since, until: until, memo: memo)
        events.append(event(2, "2026-11-29T05:00:30Z", tool: "Bash"))
        let second = ChatTurnActivity.finishedTurn(runId: "r", events: events, outcome: .done, since: since, until: until, memo: memo)
        XCTAssertEqual(memo.foldCount, 2)
        XCTAssertEqual(first.toolCallCount, 1)
        XCTAssertEqual(second.toolCallCount, 2)
    }

    func testKeyIncludesRunOutcomeAndWindow() {
        let memo = ChatFinishedTurnMemo()
        let events = [event(1, "2026-11-29T05:00:05Z")]
        _ = ChatTurnActivity.finishedTurn(runId: "r", events: events, outcome: .done, since: since, until: until, memo: memo)
        _ = ChatTurnActivity.finishedTurn(runId: "other", events: events, outcome: .done, since: since, until: until, memo: memo)
        _ = ChatTurnActivity.finishedTurn(runId: "r", events: events, outcome: .failed, since: since, until: until, memo: memo)
        _ = ChatTurnActivity.finishedTurn(runId: "r", events: events, outcome: .done, since: since, until: nil, memo: memo)
        XCTAssertEqual(memo.foldCount, 4)
    }

    func testCapacityBoundsTheCache() {
        let memo = ChatFinishedTurnMemo(capacity: 2)
        let events = [event(1, "2026-11-29T05:00:05Z")]
        for id in ["a", "b", "c"] {
            _ = ChatTurnActivity.finishedTurn(runId: id, events: events, outcome: .done, since: since, until: until, memo: memo)
        }
        XCTAssertLessThanOrEqual(memo.results.count, 2)
        _ = ChatTurnActivity.finishedTurn(runId: "c", events: events, outcome: .done, since: since, until: until, memo: memo)
        XCTAssertEqual(memo.foldCount, 3, "the newest entry survives a clear")
    }
}
