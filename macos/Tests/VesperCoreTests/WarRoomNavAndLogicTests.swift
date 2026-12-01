import Foundation
import Testing
@testable import VesperCore

@Suite("WarRoomNavAndLogic")
struct WarRoomNavAndLogicTests {
    private let fixedNow = Date(timeIntervalSince1970: 1_764_500_000) // 2025-11-30T10:53:20Z

    private func sampleSessions() -> [WarRoomSession] {
        [
            WarRoomSession(
                id: "s-decided",
                title: "Adopt Postgres Queue",
                prompt: "Should we stay on Postgres?",
                status: "decided",
                personaIds: ["p1", "p2", "p3"],
                updatedAt: "2025-11-30T10:00:00Z"
            ),
            WarRoomSession(
                id: "s-ready",
                title: "Pricing Tier Redesign",
                prompt: "Move to usage-based billing?",
                status: "ready",
                personaIds: ["p1", "p2"],
                updatedAt: "2025-11-30T09:00:00Z"
            ),
            WarRoomSession(
                id: "s-running",
                title: "Zero-Downtime Migration",
                prompt: "Cut over live traffic?",
                status: "red_team_running",
                personaIds: ["p1", "p2", "p3", "p4"],
                updatedAt: "2025-11-30T08:00:00Z"
            ),
            WarRoomSession(
                id: "s-failed",
                title: "Legacy Decommission",
                prompt: "Drop v1 API?",
                status: "failed",
                personaIds: ["p1", "p2"],
                updatedAt: "2025-11-29T08:00:00Z"
            ),
        ]
    }

    private func sampleDecisions() -> [WarRoomDecisionEntry] {
        [
            WarRoomDecisionEntry(
                id: "d-due",
                warRoomSessionId: "s-decided",
                title: "Stay on Postgres Queue",
                chosenOption: "Postgres SKIP LOCKED",
                confidencePct: 80,
                knowledgePath: "decisions/stay-on-postgres.md",
                reviewDueAt: "2025-11-28T10:00:00Z",
                status: "due"
            ),
            WarRoomDecisionEntry(
                id: "d-open",
                title: "Ship Native Mac War Room",
                chosenOption: "SwiftUI + VesperCore",
                confidencePct: 75,
                knowledgePath: "",
                reviewDueAt: "2025-12-20T10:00:00Z",
                status: "open"
            ),
            WarRoomDecisionEntry(
                id: "d-reviewed",
                title: "Adopt Swift 6 Strict Concurrency",
                chosenOption: "Enable globally",
                confidencePct: 85,
                knowledgePath: "/knowledge/decisions/swift6.md",
                reviewDueAt: "2025-10-01T10:00:00Z",
                status: "reviewed",
                outcome: "succeeded",
                outcomeScore: 1.0,
                reviewedAt: "2025-10-02T10:00:00Z"
            ),
        ]
    }

    private func sampleCalibration() -> WarRoomCalibrationStats {
        WarRoomCalibrationStats(
            totalDecisions: 3,
            reviewedCount: 1,
            dueCount: 1,
            openCount: 1,
            avgConfidencePct: 85,
            avgOutcomeRate: 100,
            brierScore: 0.08,
            calibrationGrade: "Superforecaster",
            buckets: [
                WarRoomCalibrationBucket(label: "80-89%", minPct: 80, maxPct: 89, count: 1, avgConfidencePct: 85, actualSuccessPct: 100),
            ],
            personaPrescience: [
                WarRoomPersonaPrescienceStat(personaId: "p2", personaName: "Skeptic", personaColor: "#ef4444", prescientCount: 3, participatedCount: 4, prescienceRate: 0.75),
                WarRoomPersonaPrescienceStat(personaId: "p1", personaName: "Architect", personaColor: "#3b82f6", prescientCount: 2, participatedCount: 4, prescienceRate: 0.50),
            ]
        )
    }

    // MARK: - WarRoomNav Modes

    @Test("WarRoomNav sessions mode builds overview jump items, status tones, search filter, and context menus")
    func navSessionsMode() {
        let sessions = sampleSessions()
        let decisions = sampleDecisions()
        let stats = sampleCalibration()

        let nav = WarRoomNav.navModel(
            section: .sessions,
            sessions: sessions,
            selectedSessionId: "s-ready",
            decisions: decisions,
            selectedDecisionId: nil,
            calibration: stats,
            search: "",
            now: fixedNow
        )

        #expect(nav.id == WarRoomNav.navId)
        #expect(nav.title == "War Room")
        #expect(nav.actions?.map(\.icon) == ["refresh", "plus"])
        #expect(nav.picker?.id == WarRoomNav.sectionPickerId)
        #expect(nav.picker?.value == "sessions")
        #expect(nav.picker?.options.map(\.value) == ["sessions", "ledger", "calibration"])
        #expect(nav.search?.id == WarRoomNav.searchId)
        #expect(nav.selectedId == "session:s-ready")

        #expect(nav.sections.map(\.id) == ["overview", "sessions"])
        let overview = nav.sections[0].items
        #expect(overview.count == 2)
        #expect(overview[0].id == WarRoomNav.overviewLedgerItemId)
        #expect(overview[0].badge == NavBadge(text: "1 due", tone: .blocked))
        #expect(overview[1].id == WarRoomNav.overviewCalibrationItemId)
        #expect(overview[1].trailing == "0.08")

        let sessionItems = nav.sections[1].items
        #expect(sessionItems.count == 4)
        #expect(sessionItems[0].status == .done)
        #expect(sessionItems[0].trailing == "3")
        #expect(sessionItems[1].status == .accent)
        #expect(sessionItems[2].status == .blocked)
        #expect(sessionItems[3].status == .danger)
        #expect(sessionItems[0].contextMenu?.map(\.id) == [WarRoomNav.rerunSessionMenuId, WarRoomNav.deleteSessionMenuId])
        #expect(sessionItems[0].contextMenu?[1].destructive == true)

        // Search filters sessions list
        let filtered = WarRoomNav.navModel(
            section: .sessions,
            sessions: sessions,
            selectedSessionId: nil,
            decisions: decisions,
            selectedDecisionId: nil,
            search: "pricing",
            now: fixedNow
        )
        #expect(filtered.sections[1].items.map(\.id) == ["session:s-ready"])
    }

    @Test("WarRoomNav ledger mode shows filter badges, confidence trailing, and Open in Knowledge menu")
    func navLedgerMode() {
        let decisions = sampleDecisions()

        let nav = WarRoomNav.navModel(
            section: .ledger,
            sessions: [],
            selectedSessionId: nil,
            decisions: decisions,
            selectedDecisionId: "d-due",
            ledgerFilter: .all,
            search: "",
            now: fixedNow
        )

        #expect(nav.sections.map(\.id) == ["filters", "decisions"])
        let filters = nav.sections[0].items
        #expect(filters.map(\.id) == ["filter:all", "filter:due", "filter:open", "filter:reviewed"])
        #expect(filters[1].badge == NavBadge(text: "1", tone: .blocked))

        let items = nav.sections[1].items
        #expect(items.count == 3)
        #expect(items[0].trailing == "80%")
        #expect(items[0].status == .blocked)
        #expect(items[0].contextMenu?.map(\.id) == [WarRoomNav.openKnowledgeMenuId])
        #expect(items[1].contextMenu == nil) // empty knowledgePath
        #expect(items[2].status == .done)
        #expect(nav.selectedId == "decision:d-due")
    }

    @Test("WarRoomNav calibration mode exposes overview summary and due reviews quick-action section")
    func navCalibrationMode() {
        let nav = WarRoomNav.navModel(
            section: .calibration,
            sessions: sampleSessions(),
            selectedSessionId: nil,
            decisions: sampleDecisions(),
            selectedDecisionId: nil,
            calibration: sampleCalibration(),
            now: fixedNow
        )

        #expect(nav.sections.map(\.id) == ["calibration_summary", "due_reviews"])
        #expect(nav.sections[0].items[0].trailing == "0.08")
        #expect(nav.sections[1].badge == NavBadge(text: "1", tone: .blocked))
        #expect(nav.sections[1].items.map(\.id) == ["decision:d-due"])
        #expect(nav.selectedId == WarRoomNav.overviewCalibrationItemId)
    }

    // MARK: - Command Parsing

    @Test("WarRoomNav parses all sidebar actions, pickers, search, activation, and context menus")
    func navCommandParsing() {
        #expect(WarRoomNav.action(for: .navAction(navigatorId: WarRoomNav.navId, actionId: WarRoomNav.refreshActionId, itemId: nil, menuItemId: nil)) == .refresh)
        #expect(WarRoomNav.action(for: .navAction(navigatorId: WarRoomNav.navId, actionId: WarRoomNav.newSessionActionId, itemId: nil, menuItemId: nil)) == .newSession)
        #expect(WarRoomNav.action(for: .navPicker(navigatorId: WarRoomNav.navId, pickerId: WarRoomNav.sectionPickerId, value: "ledger")) == .selectSection(.ledger))
        #expect(WarRoomNav.action(for: .navSearch(navigatorId: WarRoomNav.navId, searchId: WarRoomNav.searchId, value: "nats")) == .search("nats"))
        #expect(WarRoomNav.action(for: .navActivate(navigatorId: WarRoomNav.navId, itemId: "session:s-1", newTab: false)) == .selectSession(id: "s-1"))
        #expect(WarRoomNav.action(for: .navAction(navigatorId: WarRoomNav.navId, actionId: WarRoomNav.rerunSessionMenuId, itemId: "session:s-1", menuItemId: nil)) == .rerunSession(id: "s-1"))
        #expect(WarRoomNav.action(for: .navAction(navigatorId: WarRoomNav.navId, actionId: WarRoomNav.deleteSessionMenuId, itemId: "session:s-1", menuItemId: nil)) == .deleteSession(id: "s-1"))
        #expect(WarRoomNav.action(for: .navActivate(navigatorId: WarRoomNav.navId, itemId: "filter:due", newTab: false)) == .selectLedgerFilter(.due))
        #expect(WarRoomNav.action(for: .navActivate(navigatorId: WarRoomNav.navId, itemId: "decision:d-1", newTab: false)) == .selectDecision(id: "d-1"))
        #expect(WarRoomNav.action(for: .navAction(navigatorId: WarRoomNav.navId, actionId: WarRoomNav.openKnowledgeMenuId, itemId: "decision:d-1", menuItemId: nil)) == .openKnowledge(decisionId: "d-1"))
        #expect(WarRoomNav.action(for: .navActivate(navigatorId: WarRoomNav.navId, itemId: WarRoomNav.overviewCalibrationItemId, newTab: false)) == .selectSection(.calibration))

        // Unrelated navigator is ignored
        #expect(WarRoomNav.action(for: .navActivate(navigatorId: "other", itemId: "session:s-1", newTab: false)) == nil)
    }

    // MARK: - Logic & Formatting

    @Test("WarRoomLogic formats Brier scores, grades, countdowns, routes, and commit drafts")
    func logicFormattingAndDrafts() {
        #expect(WarRoomLogic.brierScoreText(0.084) == "0.08")
        #expect(WarRoomLogic.brierScoreText(nil) == "\u{2014}")
        #expect(WarRoomLogic.brierGrade(for: 0.08, reviewedCount: 4) == "Superforecaster")
        #expect(WarRoomLogic.brierGrade(for: 0.15, reviewedCount: 4) == "Well-Calibrated")
        #expect(WarRoomLogic.brierGrade(for: 0.22, reviewedCount: 4) == "Fair")
        #expect(WarRoomLogic.brierGrade(for: 0.31, reviewedCount: 4) == "Overconfident")
        #expect(WarRoomLogic.brierGrade(for: 0.05, reviewedCount: 0) == "Uncalibrated")

        #expect(WarRoomLogic.confidenceAdjustmentText(blindConfidence: 80, redTeamConfidence: 68) == "-12% shift")
        #expect(WarRoomLogic.confidenceAdjustmentText(blindConfidence: 70, redTeamConfidence: 75) == "+5% shift")
        #expect(WarRoomLogic.confidenceAdjustmentText(blindConfidence: 70, redTeamConfidence: 70) == "0% shift")

        #expect(WarRoomLogic.knowledgeRoute(for: "decisions/pg.md") == "/knowledge/decisions/pg.md")
        #expect(WarRoomLogic.knowledgeRoute(for: "/knowledge/decisions/pg.md") == "/knowledge/decisions/pg.md")
        #expect(WarRoomLogic.knowledgeRoute(for: "   ") == nil)
        let withArtifact = WarRoomDecisionEntry(id: "d-art", title: "Test", decisionSummary: "Ok", confidencePct: 80, knowledgeArtifactId: "art-123", knowledgePath: "Decisions/test")
        #expect(WarRoomLogic.knowledgeRoute(for: withArtifact) == "/knowledge/art-123")

        let decisions = sampleDecisions()
        #expect(WarRoomLogic.isDecisionDue(decisions[0], now: fixedNow) == true)
        #expect(WarRoomLogic.reviewCountdownText(for: decisions[0], now: fixedNow) == "Overdue by 3d")
        #expect(WarRoomLogic.reviewCountdownText(for: decisions[1], now: fixedNow) == "Due in 20d")

        let detail = WarRoomSessionDetail(
            session: WarRoomSession(
                id: "s-1",
                title: "Queue Architecture",
                prompt: "Postgres vs NATS",
                status: "ready",
                synthesis: WarRoomSynthesis(
                    recommendedBet: "Keep Postgres with SKIP LOCKED",
                    recommendedConfidencePct: 78,
                    consensusPoints: ["Lower ops overhead"],
                    tradeoffMatrix: [
                        WarRoomTradeoffRow(option: "Keep Postgres with SKIP LOCKED", upside: "Simple", downside: "Throughput ceiling", reversible: true, timeToSignal: "30d"),
                        WarRoomTradeoffRow(option: "Adopt NATS", upside: "High fanout", downside: "Extra infra", reversible: false, timeToSignal: "60d"),
                    ],
                    dissentRegister: [
                        WarRoomDissentItem(personaName: "Skeptic", stance: "Caution", confidencePct: 62, objection: "Write contention under bursts", keyRisk: "Lock storms"),
                    ],
                    suggestedKillCriteria: ["p99 enqueue > 150ms for 3 consecutive days"]
                )
            )
        )
        let draft = WarRoomLogic.defaultCommitDraft(from: detail)
        #expect(draft.title == "Queue Architecture")
        #expect(draft.chosenOption == "Keep Postgres with SKIP LOCKED")
        #expect(draft.confidencePct == 78)
        #expect(draft.alternatives.map(\.option) == ["Adopt NATS"])
        #expect(draft.killCriteria.contains("p99 enqueue > 150ms"))
        #expect(draft.dissentSummary.contains("Skeptic:"))
    }

    // MARK: - JSON Decoding & API Requests

    @Test("WarRoomAPI decodes server snake_case JSON payloads and builds exact HTTP requests")
    func apiDecodingAndRequests() throws {
        let json = """
        {
          "session": {
            "id": "11111111-1111-1111-1111-111111111111",
            "workspace_id": "22222222-2222-2222-2222-222222222222",
            "user_id": "33333333-3333-3333-3333-333333333333",
            "title": "Database Strategy",
            "prompt": "Single Postgres or split?",
            "context_summary": "10k req/s peak",
            "linked_paths": null,
            "repo_url": "",
            "status": "ready",
            "persona_ids": ["aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa"],
            "synthesis": {
              "recommended_bet": "Single Postgres",
              "recommended_confidence_pct": 82,
              "consensus_points": ["Avoid distributed transactions"],
              "tradeoff_matrix": [
                {"option": "Single Postgres", "upside": "ACID", "downside": "Vertical cap", "reversible": true, "time_to_signal": "90d"}
              ],
              "dissent_register": [],
              "suggested_kill_criteria": ["CPU > 80% sustained"],
              "summary_markdown": "## Summary"
            },
            "created_at": "2025-11-30T09:00:00Z",
            "updated_at": "2025-11-30T10:00:00Z"
          },
          "personas": [
            {"id": "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa", "name": "Architect", "color": "#3b82f6", "role": "Systems", "instructions": "", "model": "auto"}
          ],
          "blind_entries": [
            {
              "id": "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb",
              "session_id": "11111111-1111-1111-1111-111111111111",
              "workspace_id": "22222222-2222-2222-2222-222222222222",
              "persona_id": "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa",
              "persona_name": "Architect",
              "persona_color": "#3b82f6",
              "persona_role": "Systems",
              "phase": "blind",
              "stance": "Keep single DB",
              "confidence_pct": 84,
              "summary": "Simplicity wins",
              "body_markdown": "Full reasoning",
              "assumptions": ["Vertical headroom remains"],
              "risks": ["Write hotspot"],
              "model_used": "claude-sonnet",
              "latency_ms": 1240,
              "created_at": "2025-11-30T09:05:00Z"
            }
          ],
          "red_team_entries": null,
          "linked_decisions": null
        }
        """

        let detail = try JSONDecoder().decode(WarRoomSessionDetail.self, from: Data(json.utf8))
        #expect(detail.id == "11111111-1111-1111-1111-111111111111")
        #expect(detail.session.status == "ready")
        #expect(detail.session.synthesis?.recommendedConfidencePct == 82)
        #expect(detail.session.synthesis?.tradeoffMatrix.first?.timeToSignal == "90d")
        #expect(detail.blindEntries.count == 1)
        #expect(detail.blindEntries[0].confidencePct == 84)
        #expect(detail.redTeamEntries.isEmpty)
        #expect(detail.linkedDecisions.isEmpty)

        #expect(WarRoomAPI.listSessions().path == "/api/v1/war-room/sessions")
        #expect(WarRoomAPI.getSession(id: "abc").path == "/api/v1/war-room/sessions/abc")
        #expect(WarRoomAPI.runSession(id: "abc", phase: "all").method == "POST")
        #expect(WarRoomAPI.commitDecision(sessionId: "abc", body: CommitWarRoomDecisionRequest(title: "T", decisionSummary: "S", confidencePct: 80)).path == "/api/v1/war-room/sessions/abc/commit")
        #expect(WarRoomAPI.listDecisions(status: "due").pathAndQuery == "/api/v1/war-room/decisions?status=due")
        #expect(WarRoomAPI.recordOutcome(decisionId: "d1", body: RecordWarRoomOutcomeRequest(outcome: "succeeded")).path == "/api/v1/war-room/decisions/d1/outcome")
        #expect(WarRoomAPI.getCalibration().path == "/api/v1/war-room/calibration")
    }

    @Test("WarRoomLogic handles queued status and harness:model specs")
    func queuedStatusAndModelSpecs() throws {
        #expect(WarRoomLogic.isRunningStatus("queued") == true)
        #expect(WarRoomLogic.statusLabel(for: "queued") == "Queued")
        #expect(WarRoomLogic.statusPillTone(for: "queued") == "human")

        #expect(WarRoomLogic.formatModelSpec(harness: "claude_code", model: "claude-sonnet-4-6") == "claude_code:claude-sonnet-4-6")
        #expect(WarRoomLogic.formatModelSpec(harness: "local", model: "local:qwen") == "local:qwen")
        #expect(WarRoomLogic.formatModelSpec(harness: "", model: "gpt-5.4") == "")

        let parsed = WarRoomLogic.parseModelSpec("codex:gpt-5.4")
        #expect(parsed?.harness == "codex")
        #expect(parsed?.model == "gpt-5.4")
        #expect(WarRoomLogic.parseModelSpec("") == nil)

        let groups = [
            API.ChatHarnessModels(
                available: false,
                harness: .claudeCode,
                label: "Claude Code",
                models: [API.ChatModel(default: true, efforts: [], id: "claude-sonnet-4-6", label: "Sonnet 4.6")]
            ),
            API.ChatHarnessModels(
                available: true,
                harness: .codex,
                label: "Codex",
                models: [
                    API.ChatModel(default: false, efforts: [], id: "gpt-5.4-mini", label: "GPT-5.4 Mini"),
                    API.ChatModel(default: true, efforts: [], id: "gpt-5.4", label: "GPT-5.4"),
                ]
            ),
        ]
        #expect(WarRoomLogic.defaultModelSpec(from: groups) == "codex:gpt-5.4")
        #expect(WarRoomLogic.modelDisplayLabel(spec: "codex:gpt-5.4", groups: groups) == "Codex \u{00B7} GPT-5.4")
        #expect(WarRoomLogic.modelDisplayLabel(spec: "", groups: groups, defaultLabel: "Default") == "Default")

        let req = CreateWarRoomSessionRequest(
            title: "Test",
            prompt: "Prompt",
            defaultModel: "codex:gpt-5.4",
            personaModels: ["p1": "claude_code:claude-sonnet-4-6"],
            personaIds: ["p1", "p2"]
        )
        let data = try JSONEncoder().encode(req)
        let dict = try JSONSerialization.jsonObject(with: data) as? [String: Any]
        #expect(dict?["default_model"] as? String == "codex:gpt-5.4")
        #expect((dict?["persona_models"] as? [String: String])?["p1"] == "claude_code:claude-sonnet-4-6")
    }
}
