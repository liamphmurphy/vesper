import Foundation
import Testing
@testable import VesperCore

@Suite("PrintDocumentBuilder")
struct PrintDocumentBuilderTests {
    @Test func stripDuplicateLeadingHeadingMatchesIgnoringCaseAndTrailingHashes() {
        let md = "\n# Project Plan ##\n\nBody text here."
        #expect(klPrintStripDuplicateLeadingHeading(md: md, title: "project plan") == "Body text here.")
        #expect(klPrintStripDuplicateLeadingHeading(md: "# Different\n\nBody", title: "Project Plan") == "# Different\n\nBody")
        #expect(klPrintStripDuplicateLeadingHeading(md: "## Project Plan\n\nBody", title: "Project Plan") == "## Project Plan\n\nBody")
    }

    @Test func embedFallbackLabelStripsLibraryUUIDPrefix() {
        #expect(klPrintEmbedFallbackLabel(raw: "![[library:11111111-2222-4333-8444-555555555555/Harbour map]]") == "Harbour map")
        #expect(klPrintEmbedFallbackLabel(raw: "![[library:Harbour map]]") == "Harbour map")
    }

    @Test func stripObsidianBlockIdsSkipsCodeBlocksAndInlineCode() {
        let md = """
        Regular paragraph ^abc-123
        Keep `inline ^keep-1` literal ^drop-2
        ```
        fenced ^keep-3
        ```
        """
        let got = klPrintStripObsidianBlockIds(md: md)
        #expect(got.contains("Regular paragraph"))
        #expect(!got.contains("^abc-123"))
        #expect(got.contains("`inline ^keep-1`"))
        #expect(!got.contains("^drop-2"))
        #expect(got.contains("fenced ^keep-3"))
    }

    @Test func prepareKnowledgePrintExtractsCalloutsAndEmbeds() {
        let body = """
        # Architecture

        Intro line with ![[attachment:abc/diagram.png]].

        > [!warning] Heads up
        > Watch out for `> [!note]` inside code.

        ![[Notes/Subpage]]
        """
        let embeds = [
            KnowledgeEmbed(ref: "![[attachment:abc/diagram.png]]", kind: "image", title: "Diagram", url: "/api/v1/files/diagram.png", contentType: "image/png", available: true),
            KnowledgeEmbed(ref: "![[Notes/Subpage]]", kind: "page", title: "Subpage", markdown: "Nested paragraph", available: true),
        ]
        let segments = PrintDocumentBuilder.prepareKnowledgePrint(body: body, title: "Architecture", embeds: embeds)
        #expect(segments.count == 3)
        if case .markdown(let first) = segments[0] {
            #expect(first.contains("![Diagram](/api/v1/files/diagram.png)"))
        } else {
            Issue.record("expected markdown segment first")
        }
        if case .callout(_, let tone, let title, let calloutBody) = segments[1] {
            #expect(tone == .warning)
            #expect(title == "Heads up")
            #expect(calloutBody.contains("Watch out"))
        } else {
            Issue.record("expected callout segment second")
        }
        if case .embed(_, let fallback, let embed) = segments[2] {
            #expect(fallback == "Subpage")
            #expect(embed?.title == "Subpage")
        } else {
            Issue.record("expected embed segment third")
        }
    }

    @Test func printRoutesResolveNatively() {
        let reg = NativeRouteRegistry.standard(debug: false)
        #expect(reg.resolve("/print/knowledge/p1?style=editorial")?.screen == .printKnowledge)
        #expect(reg.resolve("/print/artifacts/a1?version=v2")?.screen == .printArtifact)
    }
}

