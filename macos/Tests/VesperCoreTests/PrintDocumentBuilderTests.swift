import Foundation
import Testing
@testable import VesperCore

@Suite("PrintDocumentBuilder")
struct PrintDocumentBuilderTests {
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

