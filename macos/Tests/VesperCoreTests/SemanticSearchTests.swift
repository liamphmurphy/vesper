import XCTest
@testable import VesperCore

final class SemanticSearchTests: XCTestCase {
    func testSemanticRelatedRequestAndDecoding() throws {
        let req = SemanticSearchAPI.related(kind: "page", id: "page-123", limit: 8, includeAgent: true)
        XCTAssertEqual(req.method, "GET")
        XCTAssertEqual(req.path, "/api/v1/search/related")
        XCTAssertTrue(req.query.contains(URLQueryItem(name: "kind", value: "page")))
        XCTAssertTrue(req.query.contains(URLQueryItem(name: "id", value: "page-123")))
        XCTAssertTrue(req.query.contains(URLQueryItem(name: "limit", value: "8")))
        XCTAssertTrue(req.query.contains(URLQueryItem(name: "include_agent", value: "true")))

        let json = """
        {
          "enabled": true,
          "model": "apple-nl-en-v1",
          "items": [
            {"kind":"page","id":"p1","title":"Auth Spec","subtitle":"Security/Auth","snippet":"Passkeys","href":"/knowledge/p1","score":0.82,"updated_at":"2026-11-29T01:00:00Z"},
            {"kind":"memory","id":"m1","title":"Prefers passkeys","subtitle":"preference","snippet":"Use passkeys","href":"/settings/memory?focus=m1","score":0.74,"updated_at":"2026-11-29T01:00:00Z"},
            {"kind":"chat","id":"c1","title":"SSO review","subtitle":"Chat","snippet":"OAuth cookies","href":"/chat/c1","score":0.66,"updated_at":"2026-11-29T01:00:00Z"}
          ]
        }
        """.data(using: .utf8)!
        let decoded = try JSONDecoder().decode(SemanticRelatedResponse.self, from: json)
        XCTAssertTrue(decoded.enabled)
        XCTAssertEqual(RelatedContextLogic.modelDisplayName(decoded.model), "Apple On-Device NL")

        let sections = RelatedContextLogic.sections(from: decoded.items)
        XCTAssertEqual(sections.map(\.id), ["page", "memory", "chat"])
        XCTAssertEqual(RelatedContextLogic.similarityBadge(0.824), "82%")
        XCTAssertEqual(RelatedContextLogic.similarityBadge(1.2), "100%")
    }

    func testInspectorsExposeRelatedContextTab() {
        let chatModel = ChatInspectorLogic.buildInspectorModel(ChatInspectorLogic.Input(chatId: "chat-1"))
        XCTAssertTrue(chatModel.tabs.contains(where: { $0.id == ChatInspectorLogic.relatedTabId }))

        let knowledgeModel = KnowledgeInspectorLogic.buildInspectorModel(
            destination: .page(id: "page-1"),
            loadedPage: nil,
            headings: [],
            open: true,
            activeTabId: KnowledgeInspectorLogic.relatedTabId
        )
        XCTAssertTrue(knowledgeModel.tabs.contains(where: { $0.id == KnowledgeInspectorLogic.relatedTabId }))
        XCTAssertEqual(knowledgeModel.activeTabId, KnowledgeInspectorLogic.relatedTabId)
    }
}
