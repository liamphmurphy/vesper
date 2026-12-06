import XCTest
@testable import VesperCore

/// The web's markdown rewrites, with the cases from web/lib/wikilinks.test.mjs and
/// chat-sources.test.mjs.
final class MarkdownSourceTests: XCTestCase {
    func testWikiLinksRenderAsTitlesWithoutChangingTheirDestinations() {
        let ref = MarkdownSource.wikiRefs("[[Campaign/Sessions/Session 27#Summary]]")[0]
        XCTAssertEqual(MarkdownSource.defaultLabel(target: ref.target, anchor: ref.anchor, display: ref.display), "Session 27 › Summary")
        XCTAssertEqual(MarkdownSource.defaultLabel(target: ref.target, anchor: ref.anchor, display: "Recap"), "Recap")
        XCTAssertEqual(MarkdownSource.linkify("[[Campaign/Sessions/Session 27]]"), "[Session 27](wikilink:Campaign%2FSessions%2FSession%2027)")
        XCTAssertEqual(MarkdownSource.linkify("`[[Campaign/Note]]`\n```\n[[Campaign/Note]]\n```"), "`[[Campaign/Note]]`\n```\n[[Campaign/Note]]\n```")
    }

    func testWikiRefsSplitTargetAnchorAndDisplay() {
        let refs = MarkdownSource.wikiRefs("![[a/b#c|d]] and [[x\\|y]] and [[|]]")
        XCTAssertEqual(refs, [
            .init(ref: "a/b#c|d", target: "a/b", anchor: "c", display: "d", embed: true),
            .init(ref: "x|y", target: "x", anchor: "", display: "y", embed: false),
        ])
    }

    func testOnlyNumbersTheListDefinesBecomeCitationsAndNeverInCode() {
        XCTAssertEqual(MarkdownSource.linkCitations("See [1][2] and [9].", numbers: [1, 2]), "See [1](cite:1)[2](cite:2) and [9].")
        XCTAssertEqual(MarkdownSource.linkCitations("`[1]`\n```\n[1]\n```\n[[1]] [1](x) [1]: y", numbers: [1]), "`[1]`\n```\n[1]\n```\n[[1]] [1](x) [1]: y")
        XCTAssertEqual(MarkdownSource.linkCitations("[1]", numbers: []), "[1]")
    }

    func testBareTicketKeysBecomeWikiLinksOutsideCodeAndLinks() {
        XCTAssertEqual(MarkdownSource.linkTicketKeys("PAY-1 and [[PAY-2]] and `PAY-3`"), "[[PAY-1]] and [[PAY-2]] and `PAY-3`")
        XCTAssertEqual(MarkdownSource.linkTicketKeys("éPAY-1 xPAY-2 PAY-3x"), "é[[PAY-1]] xPAY-2 PAY-3x")
        XCTAssertEqual(MarkdownSource.linkTicketKeys("```\nPAY-1\n```"), "```\nPAY-1\n```")
    }

    func testEncodeURIComponentMatchesJavaScript() {
        XCTAssertEqual(MarkdownSource.encodeURIComponent("a b/c#d|é!*'()~"), "a%20b%2Fc%23d%7C%C3%A9!*'()~")
    }

    func testMathIsMarkedForTheParser() {
        let doc = MarkdownParser.parse("$$\nx^2\n$$\n\nCost $$a_1$$ and $5, `$$b$$` stays code.")
        XCTAssertEqual(doc.blocks, [
            .math("x^2"),
            .paragraph([.text("Cost "), .math("a_1"), .text(" and $5, "), .code("$$b$$"), .text(" stays code.")]),
        ])
    }

    func testFenceLanguagesFollowTheWeb() {
        XCTAssertEqual(MarkdownSource.language(fromFence: "TS title=x"), "typescript")
        XCTAssertEqual(MarkdownSource.language(fromFence: "bash"), "shellscript")
        XCTAssertNil(MarkdownSource.language(fromFence: "mermaid"))
        XCTAssertEqual(MarkdownSource.fenceLabel(""), "text")
        XCTAssertEqual(MarkdownSource.fenceLabel("go main.go"), "go")
    }

    func testWorkspaceFileReferenceParsingAndGuards() {
        // Valid workspace file references
        XCTAssertEqual(
            WorkspaceFileReference.parse("server/internal/runs/scheduled.go:513-585"),
            WorkspaceFileReference(path: "server/internal/runs/scheduled.go", line: 513, endLine: 585)
        )
        XCTAssertEqual(
            WorkspaceFileReference.parse("./server/go.mod:3:1"),
            WorkspaceFileReference(path: "server/go.mod", line: 3, column: 1)
        )
        XCTAssertEqual(
            WorkspaceFileReference.parse("deploy/microvm/kernel.Dockerfile"),
            WorkspaceFileReference(path: "deploy/microvm/kernel.Dockerfile")
        )
        XCTAssertEqual(
            WorkspaceFileReference.parse("deploy/agent-base/Dockerfile:5"),
            WorkspaceFileReference(path: "deploy/agent-base/Dockerfile", line: 5)
        )
        XCTAssertEqual(
            WorkspaceFileReference.parse("ChatScreen.swift:42"),
            WorkspaceFileReference(path: "ChatScreen.swift", line: 42)
        )
        XCTAssertEqual(
            WorkspaceFileReference.parse("Makefile:10"),
            WorkspaceFileReference(path: "Makefile", line: 10)
        )
        XCTAssertEqual(
            WorkspaceFileReference.parse("server/main.go#L12-L20"),
            WorkspaceFileReference(path: "server/main.go", line: 12, endLine: 20)
        )

        // False-positive guards
        XCTAssertNil(WorkspaceFileReference.parse("https://example.com/path/file.go"))
        XCTAssertNil(WorkspaceFileReference.parse("github.com/jackc/pgx/v5"))
        XCTAssertNil(WorkspaceFileReference.parse("golang.org/x/net"))
        XCTAssertNil(WorkspaceFileReference.parse("origin/main"))
        XCTAssertNil(WorkspaceFileReference.parse("application/json"))
        XCTAssertNil(WorkspaceFileReference.parse("/api/v1/chats"))
        XCTAssertNil(WorkspaceFileReference.parse("../secret.txt"))
        XCTAssertNil(WorkspaceFileReference.parse("server/../etc/passwd"))
        XCTAssertNil(WorkspaceFileReference.parse("v1.2.3"))
        XCTAssertNil(WorkspaceFileReference.parse("ActivitySceneView.swift"))
        XCTAssertNil(WorkspaceFileReference.parse("git diff server/go.mod"))
    }

    func testFileURLDecodingAndWorkspaceLinkRewriting() {
        let containerURL = URL(string: "file:///workspace/server/internal/runs/scheduled.go#L513-L585")!
        XCTAssertEqual(
            MarkdownLinkTarget(url: containerURL),
            .workspaceFile(WorkspaceFileReference(path: "server/internal/runs/scheduled.go", line: 513, endLine: 585))
        )

        let localURL = URL(string: "file:///Users/liam/notes.md#L12")!
        XCTAssertEqual(
            MarkdownLinkTarget(url: localURL),
            .workspaceFile(WorkspaceFileReference(path: "/Users/liam/notes.md", line: 12))
        )

        let input = "Check `server/go.mod:3` and deploy/microvm/kernel.Dockerfile:5, not https://example.com/a/b.go or `origin/main` or [already](https://x.io/a/b.go).\n```\nserver/ignored.go:1\n```"
        let rewritten = MarkdownSource.linkWorkspaceFiles(input)
        XCTAssertTrue(rewritten.contains("[`server/go.mod:3`](vesper-file:server%2Fgo.mod?line=3)"))
        XCTAssertTrue(rewritten.contains("[deploy/microvm/kernel.Dockerfile:5](vesper-file:deploy%2Fmicrovm%2Fkernel.Dockerfile?line=5),"))
        XCTAssertTrue(rewritten.contains("https://example.com/a/b.go"))
        XCTAssertTrue(rewritten.contains("`origin/main`"))
        XCTAssertTrue(rewritten.contains("[already](https://x.io/a/b.go)"))
        XCTAssertTrue(rewritten.contains("```\nserver/ignored.go:1\n```"))
    }
}
