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
        XCTAssertEqual(RelatedContextLogic.modelDisplayName("bge-small-en-v1.5"), "BGE Small v1.5 (On-Device)")
        XCTAssertEqual(RelatedContextLogic.modelDisplayName("snowflake-arctic-embed-xs"), "Arctic Embed XS (On-Device)")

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
                        "pin_scope": .string("global"),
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
        XCTAssertEqual(live.recalledContext?.items.first?.pinScope, "global")
        XCTAssertEqual(live.recalledContext?.items.last?.reason, "memory_tail")

        let finished = ChatTurnActivity.finishedTurn(events: [ev], outcome: .done, since: "2026-11-29T03:59:59Z")
        XCTAssertEqual(finished.recalledContext?.items.count, 2)
    }

    func testRecalledContextPillUnpinAndGlobalScopeClearing() {
        let globalPinned = ChatRecalledContextItem(id: "p1", kind: "page", title: "Spec", pinned: true, pinScope: "global")
        let chatPinned = ChatRecalledContextItem(id: "p2", kind: "page", title: "Notes", pinned: true, pinScope: "chat")
        let legacyPinned = ChatRecalledContextItem(id: "p3", kind: "page", title: "Legacy", pinned: true, pinScope: nil)
        let normal = ChatRecalledContextItem(id: "p4", kind: "page", title: "Normal", pinned: false)

        // Server-pinned item starts pinned with its scope label, and `.cleared` flips isPinned to false.
        XCTAssertTrue(RelatedContextLogic.isPinned(item: globalPinned, override: nil))
        XCTAssertEqual(RelatedContextLogic.pinScopeLabel(item: globalPinned, override: nil), "All chats")
        XCTAssertEqual(RelatedContextLogic.clearChatScopes(for: globalPinned, override: nil, chatId: "c1"), [nil])
        XCTAssertFalse(RelatedContextLogic.isPinned(item: globalPinned, override: .cleared))
        XCTAssertNil(RelatedContextLogic.pinScopeLabel(item: globalPinned, override: .cleared))

        // Chat-scoped pin only clears chatId; legacy pin without pinScope clears both chat and global.
        XCTAssertEqual(RelatedContextLogic.clearChatScopes(for: chatPinned, override: nil, chatId: "c1"), ["c1"])
        XCTAssertEqual(RelatedContextLogic.clearChatScopes(for: legacyPinned, override: nil, chatId: "c1"), ["c1", nil])

        // Local global mute clears only global scope (`nil`), not chat scope.
        let globalMute: RelatedContextLogic.RecalledContextPrefOverride = .muted(chatScoped: false)
        XCTAssertTrue(RelatedContextLogic.isMuted(override: globalMute))
        XCTAssertFalse(RelatedContextLogic.isPinned(item: globalPinned, override: globalMute))
        XCTAssertEqual(RelatedContextLogic.clearChatScopes(for: normal, override: globalMute, chatId: "c1"), [nil])
        XCTAssertEqual(
            RelatedContextLogic.overrideAfterClearing(item: globalPinned, previousOverride: globalMute),
            .cleared
        )

        // Clearing a chat-scoped mute over a globally pinned item restores the underlying global pin.
        let chatMute: RelatedContextLogic.RecalledContextPrefOverride = .muted(chatScoped: true)
        XCTAssertEqual(RelatedContextLogic.clearChatScopes(for: globalPinned, override: chatMute, chatId: "c1"), ["c1"])
        XCTAssertNil(RelatedContextLogic.overrideAfterClearing(item: globalPinned, previousOverride: chatMute))
    }

    func testLivingMemoryInsightsDecodingAndRequests() throws {
        let listReq = SemanticSearchAPI.memoryInsights(status: "open", kind: "contradiction")
        XCTAssertEqual(listReq.path, "/api/v1/memories/insights")
        XCTAssertTrue(listReq.query.contains(URLQueryItem(name: "kind", value: "contradiction")))

        let runReq = SemanticSearchAPI.runMemorySleepPass()
        XCTAssertEqual(runReq.method, "POST")
        XCTAssertEqual(runReq.path, "/api/v1/memories/insights/run")

        let resolveReq = SemanticSearchAPI.resolveMemoryInsight(id: "ins-1", action: "retire_older")
        XCTAssertEqual(resolveReq.method, "POST")
        XCTAssertEqual(resolveReq.path, "/api/v1/memories/insights/ins-1/resolve")

        let payload = """
        {
          "insights": [
            {
              "id": "ins-1",
              "kind": "contradiction",
              "status": "open",
              "title": "Possible conflict: Alcohol change vs Evening drinks",
              "summary": "Opposite stance on same topic.",
              "detail": "Newer vs Older",
              "source_refs": [
                {"kind":"memory","id":"m2","title":"Stopped drinking","href":"/settings/memory?focus=m2","role":"newer"},
                {"kind":"memory","id":"m1","title":"Drinks beer","href":"/settings/memory?focus=m1","role":"older"}
              ],
              "confidence": 0.88,
              "created_at": "2026-11-29T04:00:00Z",
              "updated_at": "2026-11-29T04:00:00Z"
            }
          ],
          "counts": {"contradiction": 1, "stale": 2, "synthesis": 3, "total": 6},
          "freshness": {
            "m1": {"score": 0.28, "label": "stale", "stale": true, "days_since_active": 95, "threshold_days": 60, "recall_count": 0}
          }
        }
        """.data(using: .utf8)!
        let decoded = try JSONDecoder().decode(MemoryInsightsResponse.self, from: payload)
        XCTAssertEqual(decoded.counts.total, 6)
        XCTAssertEqual(decoded.insights.first?.sourceRefs.count, 2)
        XCTAssertEqual(decoded.freshness["m1"]?.stale, true)
        XCTAssertEqual(decoded.freshness["m1"]?.daysSinceActive, 95)
    }

    func testUniversalContextFabricSourcesAndWorkspaceSearch() throws {
        let items = [
            SemanticRelatedItem(kind: "page", id: "p1", title: "Runbook"),
            SemanticRelatedItem(kind: "recording", id: "r1", title: "Weekly Sync"),
            SemanticRelatedItem(kind: "mail", id: "e1", title: "Flight Receipt"),
            SemanticRelatedItem(kind: "calendar", id: "c1", title: "Design Review"),
            SemanticRelatedItem(kind: "annotation", id: "a1", title: "FSRS-5 Note"),
            SemanticRelatedItem(kind: "sheet", id: "s1", title: "Q4 Budget"),
            SemanticRelatedItem(kind: "memory", id: "m1", title: "Prefers Go"),
            SemanticRelatedItem(kind: "chat", id: "ch1", title: "Architecture"),
            SemanticRelatedItem(kind: "library", id: "l1", title: "Spec.pdf"),
        ]
        let sections = RelatedContextLogic.sections(from: items)
        XCTAssertEqual(
            sections.map(\.id),
            ["page", "recording", "mail", "calendar", "annotation", "sheet", "memory", "chat", "library"]
        )
        XCTAssertEqual(RelatedContextLogic.kindDisplayName("recording"), "Recording")
        XCTAssertEqual(RelatedContextLogic.kindIcon("recording"), "waveform")
        XCTAssertEqual(RelatedContextLogic.kindIcon("sheet"), "tablecells")

        let searchReq = SemanticSearchAPI.workspaceSearch(query: "budget", kinds: ["sheet", "mail"], spaceId: "sp-1", limit: 12)
        XCTAssertEqual(searchReq.path, "/api/v1/search/workspace")
        XCTAssertTrue(searchReq.query.contains(URLQueryItem(name: "q", value: "budget")))
        XCTAssertTrue(searchReq.query.contains(URLQueryItem(name: "kinds", value: "sheet,mail")))
        XCTAssertTrue(searchReq.query.contains(URLQueryItem(name: "space_id", value: "sp-1")))

        let settingsJSON = """
        {
          "sources": [
            {
              "source_kind": "mail",
              "label": "Mail Threads",
              "description": "Sanitized email digests",
              "enabled": true,
              "local_only": true,
              "excluded_folders": ["Receipts", "Personal"],
              "docs": 42,
              "chunks": 64
            }
          ]
        }
        """.data(using: .utf8)!
        let decodedSettings = try JSONDecoder().decode(SemanticSourceSettingsResponse.self, from: settingsJSON)
        XCTAssertEqual(decodedSettings.sources.count, 1)
        XCTAssertEqual(decodedSettings.sources[0].sourceKind, "mail")
        XCTAssertTrue(decodedSettings.sources[0].localOnly)
        XCTAssertEqual(decodedSettings.sources[0].excludedFolders, ["Receipts", "Personal"])
        XCTAssertEqual(decodedSettings.sources[0].docs, 42)
    }

    func testFolderSyncDecodingAndRequests() throws {
        let syncJSON = """
        {
          "syncs": [
            {
              "id": "sync-1",
              "local_path": "/tmp/obsidian-vault",
              "knowledge_prefix": "Obsidian",
              "direction": "bidirectional",
              "conflict_policy": "keep_both",
              "enabled": true,
              "files_synced": 18,
              "open_conflicts": 1,
              "last_synced_at": "2026-11-30T01:00:00Z",
              "last_error": "",
              "created_at": "2026-11-30T00:00:00Z",
              "updated_at": "2026-11-30T01:00:00Z"
            }
          ]
        }
        """.data(using: .utf8)!
        let decoded = try JSONDecoder().decode(KnowledgeFolderSyncsResponse.self, from: syncJSON)
        XCTAssertEqual(decoded.syncs.count, 1)
        XCTAssertEqual(decoded.syncs[0].folderName, "obsidian-vault")
        XCTAssertEqual(decoded.syncs[0].directionLabel, "Two-Way")
        XCTAssertEqual(decoded.syncs[0].policyLabel, "Keep both")
        XCTAssertEqual(decoded.syncs[0].openConflicts, 1)

        let conflictReq = FolderSyncAPI.resolveConflict(conflictId: "cf-1", resolution: "use_local")
        XCTAssertEqual(conflictReq.method, "POST")
        XCTAssertEqual(conflictReq.path, "/api/v1/knowledge/folder-syncs/conflicts/cf-1/resolve")
    }

    func testInlineWikiLinkTriggerAndMultiSourceChips() {
        let text = "Summarize [[weekly standup"
        let trigger = ChatComposerContextLogic.detectWikiLinkTrigger(in: text, cursorUTF16: text.utf16.count)
        XCTAssertEqual(trigger?.query, "weekly standup")
        XCTAssertEqual(trigger?.startUTF16, 10)

        let closed = "Summarize [[weekly]] next"
        XCTAssertNil(ChatComposerContextLogic.detectWikiLinkTrigger(in: closed, cursorUTF16: closed.utf16.count))

        if let trigger {
            let stripped = ChatComposerContextLogic.stripWikiLinkTrigger(trigger, from: text)
            XCTAssertEqual(stripped.text, "Summarize ")
            XCTAssertEqual(stripped.cursorUTF16, 10)
        }

        let recChip = ChatComposerContextLogic.chip(from: SemanticRelatedItem(kind: "recording", id: "rec-1", title: "Standup"))
        XCTAssertEqual(recChip?.kind, .recording)
        XCTAssertEqual(recChip?.sfSymbol, "waveform")
        XCTAssertEqual(recChip?.asAPIContextRef?.kind, .recording)
        XCTAssertEqual(recChip?.asAPIContextRef?.id, "rec-1")

        let mailChip = ChatComposerContextLogic.chip(from: SemanticRelatedItem(kind: "mail", id: "mail-9", title: "Receipt"))
        XCTAssertEqual(mailChip?.asAPIContextRef?.kind, .mail)
        let sheetChip = ChatComposerContextLogic.chip(from: SemanticRelatedItem(kind: "sheet", id: "sh-2", title: "Budget"))
        XCTAssertEqual(sheetChip?.asAPIContextRef?.kind, .sheet)
    }
}
