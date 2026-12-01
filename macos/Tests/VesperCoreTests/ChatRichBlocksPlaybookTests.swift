import XCTest
@testable import VesperCore

/// Personas learn every rich block from one playbook (server/internal/agents/rich_blocks_skill.md,
/// shipped to them as the vesper-rich-blocks skill). Each example in it must draw as its card here,
/// or a persona following the playbook would show the person an error.
final class ChatRichBlocksPlaybookTests: XCTestCase {
    private func playbook() throws -> String {
        let url = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent() // VesperCoreTests
            .deletingLastPathComponent() // Tests
            .deletingLastPathComponent() // macos
            .deletingLastPathComponent() // repository root
            .appendingPathComponent("server/internal/agents/rich_blocks_skill.md")
        return try String(contentsOf: url, encoding: .utf8)
    }

    /// Every fenced example in the playbook, as (tag, body).
    private func examples(in markdown: String) -> [(tag: String, body: String)] {
        var out: [(String, String)] = []
        var current: (tag: String, lines: [String])?
        for line in markdown.components(separatedBy: "\n") {
            if var open = current {
                if line == "```" {
                    out.append((open.tag, open.lines.joined(separator: "\n")))
                    current = nil
                } else {
                    open.lines.append(line)
                    current = open
                }
            } else if line.hasPrefix("```"), line.count > 3 {
                current = (String(line.dropFirst(3)), [])
            }
        }
        return out
    }

    func testEveryPlaybookExampleDrawsAsItsCard() throws {
        let examples = examples(in: try playbook())
        XCTAssertGreaterThanOrEqual(examples.count, ChatRichBlockKind.allCases.count)
        var seen: Set<ChatRichBlockKind> = []
        for (tag, body) in examples {
            guard let kind = ChatRichBlockKind.classify(info: tag) else {
                XCTFail("the playbook documents \(tag), which the app doesn't draw")
                continue
            }
            seen.insert(kind)
            let segments = ChatTranscriptLogic.parseSegments("```\(tag)\n\(body)\n```")
            XCTAssertEqual(segments.count, 1, tag)
            switch segments.first {
            case .richBlock(let block, let source, let index)?:
                XCTAssertEqual(block.kind, kind)
                XCTAssertEqual(source, body)
                XCTAssertEqual(index, 0)
                XCTAssertFalse(block.title.isEmpty, tag)
                XCTAssertFalse(block.markdownFallback.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty, "\(tag) has no markdown fallback")
            case .invalidBlock(_, let error, _)?:
                XCTFail("the playbook's \(tag) example doesn't parse: \(error)")
            default:
                XCTFail("the playbook's \(tag) example isn't a rich block: \(String(describing: segments.first))")
            }
        }
        XCTAssertEqual(seen, Set(ChatRichBlockKind.allCases), "every kind needs a playbook example")
    }

    func testRichBlocksInOneMessageAreNumberedInOrder() throws {
        let byTag = Dictionary(examples(in: try playbook()).map { ($0.tag, $0.body) }, uniquingKeysWith: { first, _ in first })
        let estimate = try XCTUnwrap(byTag["estimate"])
        let gauge = try XCTUnwrap(byTag["gauge"])
        let body = "Plan:\n\n```estimate\n\(estimate)\n```\n\nand\n\n```gauge\n\(gauge)\n```\n\n```chart\n{\"type\":\"sparkline\",\"values\":[1,2]}\n```"
        let indexes = ChatTranscriptLogic.parseSegments(body).compactMap { segment -> Int? in
            if case .richBlock(_, _, let index) = segment { return index }
            return nil
        }
        XCTAssertEqual(indexes, [0, 1])
    }
}
