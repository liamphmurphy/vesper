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

    func testAutoRAGRecalledContextParsingAndLibrarySection() throws {
        let items = [
            SemanticRelatedItem(kind: "page", id: "p1", title: "Spec"),
            SemanticRelatedItem(kind: "library", id: "l1", title: "Architecture.pdf", subtitle: "Architecture.pdf", href: "/library?item=l1", score: 0.77),
        ]
        XCTAssertEqual(RelatedContextLogic.sections(from: items).map(\.id), ["page", "library"])

        let prefJSON = """
        {"preferences":[{"id":"pref-1","chat_id":"c1","kind":"page","source_id":"p1","mode":"pin","title":"Spec","href":"/knowledge/p1","updated_at":"2026-11-29T01:00:00Z"}]}
        """.data(using: .utf8)!
        let decodedPrefs = try JSONDecoder().decode(ContextPreferencesResponse.self, from: prefJSON)
        XCTAssertEqual(decodedPrefs.preferences.count, 1)
        XCTAssertEqual(decodedPrefs.preferences[0].mode, "pin")
        XCTAssertEqual(decodedPrefs.preferences[0].chatId, "c1")

        let ev = ChatRunEvent(
            seq: 1,
            type: "lifecycle",
            at: "2026-11-29T04:00:00Z",
            payload: [
                "state": .string("context_recalled"),
                "elapsed_ms": .int(8),
                "model": .string("apple-nl-en-v1"),
                "items": .array([
                    .object([
                        "kind": .string("page"),
                        "id": .string("p1"),
                        "title": .string("Postgres WAL Runbook"),
                        "subtitle": .string("Ops/Postgres WAL"),
                        "snippet": .string("Check pg_stat_replication lag."),
                        "href": .string("/knowledge/p1"),
                        "score": .double(0.84),
                        "pinned": .bool(true),
                        "reason": .string("pinned"),
                    ]),
                    .object([
                        "kind": .string("memory"),
                        "id": .string("m99"),
                        "title": .string("Long-tail preference"),
                        "snippet": .string("Prefer passkeys"),
                        "href": .string("/settings/memory?focus=m99"),
                        "score": .double(0.61),
                        "reason": .string("memory_tail"),
                    ]),
                ]),
            ]
        )

        let live = ChatTurnActivity.fold(events: [ev], since: "2026-11-29T03:59:59Z")
        XCTAssertEqual(live.recalledContext?.elapsedMs, 8)
        XCTAssertEqual(live.recalledContext?.items.count, 2)
        XCTAssertEqual(live.recalledContext?.items.first?.pinned, true)
        XCTAssertEqual(live.recalledContext?.items.last?.reason, "memory_tail")

        let finished = ChatTurnActivity.finishedTurn(events: [ev], outcome: .done, since: "2026-11-29T03:59:59Z")
        XCTAssertEqual(finished.recalledContext?.items.count, 2)
    }
}
