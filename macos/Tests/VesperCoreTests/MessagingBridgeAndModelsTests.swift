import XCTest
@testable import VesperCore

final class MessagingBridgeAndModelsTests: XCTestCase {
    func testMessagingBridgeSettingsRouteAndKeywords() {
        XCTAssertEqual(SettingsRouteResolver.resolve("/settings?section=messaging-bridge"), .pane(pane: .messagingBridge))
        XCTAssertEqual(SettingsRouteResolver.resolve("/settings/messaging-bridge"), .pane(pane: .messagingBridge))
        XCTAssertTrue(SettingsRouteResolver.matchesPane(.messagingBridge, title: "Messaging Bridge", query: "imessage"))
        XCTAssertTrue(SettingsRouteResolver.matchesPane(.messagingBridge, title: "Messaging Bridge", query: "signal"))
    }

    func testRollbackSlashCommandRegistered() {
        let cmd = ChatSlashCommand.named("rollback")
        XCTAssertNotNil(cmd)
        XCTAssertEqual(cmd?.name, "rollback")
        XCTAssertTrue(cmd?.optionalArg == true)
    }

    func testMessagingBridgeConfigDecoding() throws {
        let json = """
        {
          "config": {
            "workspace_id": "ws-1",
            "enabled": true,
            "transport": "imessage",
            "allowlisted_senders": ["+15551234567"],
            "default_space_id": "sp-1",
            "quiet_hours_enabled": true,
            "quiet_hours_start": "22:00",
            "quiet_hours_end": "07:00",
            "coalesce_window_sec": 45,
            "high_risk_confirm": true
          },
          "transports": [
            {"name": "imessage", "available": true, "status": "ready", "detail": "macOS active"}
          ]
        }
        """.data(using: .utf8)!
        let decoded = try JSONDecoder().decode(MessagingBridgeConfigResponse.self, from: json)
        XCTAssertTrue(decoded.config.enabled)
        XCTAssertEqual(decoded.config.transport, "imessage")
        XCTAssertEqual(decoded.config.allowlistedSenders, ["+15551234567"])
        XCTAssertEqual(decoded.transports.first?.available, true)
    }

    func testSkillProposalDecodingAndFlags() throws {
        let json = """
        {
          "id": "p-1",
          "workspace_id": "ws-1",
          "kind": "propose",
          "scope": "project",
          "target_id": "judy",
          "project_key": "VESPER",
          "name": "swift-tests",
          "description": "Run swift tests",
          "body": "# Swift Tests",
          "rationale": "Reused frequently",
          "guard_status": "flagged",
          "guard_findings": ["embedded secret or credential detected"],
          "resolved_skill_count": 30,
          "max_skills": 30,
          "status": "pending",
          "created_at": "2026-12-03T01:00:00Z"
        }
        """.data(using: .utf8)!
        let prop = try JSONDecoder().decode(SkillProposal.self, from: json)
        XCTAssertTrue(prop.isFlagged)
        XCTAssertTrue(prop.hitsCapacity)
        XCTAssertFalse(prop.isCuratorCleanup)
    }

    func testRollbackPreviewDecoding() throws {
        let json = """
        {
          "checkpoint": {
            "id": "cp-1",
            "workspace_id": "ws-1",
            "chat_id": "chat-1",
            "turn_index": 2,
            "kind": "git_tree",
            "workspace_path": "/tmp/repo",
            "git_tree_sha": "abc1234567",
            "snapshot_bytes": 0,
            "knowledge_page_ids": [],
            "knowledge_version_ids": [],
            "created_at": "2026-12-03T01:00:00Z"
          },
          "files": [
            {"path": "a.swift", "status": "M", "conflicted": false, "default_selected": true},
            {"path": "b.swift", "status": "M", "conflicted": true, "default_selected": false}
          ],
          "patch": "diff --git a/a.swift b/a.swift"
        }
        """.data(using: .utf8)!
        let preview = try JSONDecoder().decode(RollbackPreview.self, from: json)
        XCTAssertEqual(preview.files.count, 2)
        XCTAssertTrue(preview.files[0].defaultSelected)
        XCTAssertTrue(preview.files[1].conflicted)
        XCTAssertFalse(preview.files[1].defaultSelected)
    }

    func testAutoMinedSkillProposalAndMiningJobDecodingAndHeaderPill() throws {
        let propJSON = """
        {
          "id": "p-2",
          "workspace_id": "ws-1",
          "chat_id": "chat-1",
          "kind": "auto_mined",
          "scope": "space",
          "target_id": "sp-1",
          "name": "vesper-sql-errors",
          "description": "Handle SQL errors explicitly",
          "body": "Never use _ = pool.Exec",
          "rationale": "Caught by PR gate",
          "guard_status": "clean",
          "guard_findings": [],
          "resolved_skill_count": 3,
          "max_skills": 30,
          "status": "pending",
          "source_kind": "pr_gate_remediation",
          "evidence_summary": "no-swallowed-sql-errors -> handled err",
          "model_used": "claude-code:haiku",
          "created_at": "2026-12-06T04:00:00Z"
        }
        """.data(using: .utf8)!
        let prop = try JSONDecoder().decode(SkillProposal.self, from: propJSON)
        XCTAssertTrue(prop.isAutoMined)
        XCTAssertEqual(prop.sourceBadgeLabel, "From PR gate fix")
        XCTAssertEqual(prop.scopeDisplayLabel, "space")
        XCTAssertEqual(prop.evidenceSummary, "no-swallowed-sql-errors -> handled err")

        let jobJSON = """
        {
          "id": "j-1",
          "workspace_id": "ws-1",
          "chat_id": "chat-1",
          "source_kind": "pr_gate_remediation",
          "source_event_id": "remediation:t-1",
          "status": "running",
          "payload": {
            "trigger_summary": "PR quality gate failed then passed"
          },
          "run_after": "2026-12-06T04:00:00Z",
          "attempts": 1,
          "created_at": "2026-12-06T04:00:00Z"
        }
        """.data(using: .utf8)!
        let job = try JSONDecoder().decode(SkillMiningJob.self, from: jobJSON)
        XCTAssertTrue(job.isRunning)
        XCTAssertTrue(job.isActive)
        XCTAssertEqual(job.activityHeadline, "Learning from PR gate fix…")

        // Header pill prioritizes running -> queued -> pending proposals -> nil when idle.
        let runningPill = SkillLearningDisplay.headerPillSummary(jobs: [job], pendingProposals: [prop])
        XCTAssertEqual(runningPill?.phase, .learning)
        XCTAssertEqual(runningPill?.label, "Learning…")

        let learnedPill = SkillLearningDisplay.headerPillSummary(jobs: [], pendingProposals: [prop])
        XCTAssertEqual(learnedPill?.phase, .learned)
        XCTAssertEqual(learnedPill?.label, "Learned 1 skill")

        XCTAssertNil(SkillLearningDisplay.headerPillSummary(jobs: [], pendingProposals: []))

        // LiveUpdates invalidation covers both skill_mining and skill_proposal events.
        let miningInv = LiveUpdates.invalidation(for: ServerEvent(type: "skill_mining.updated", ids: ["j-1"]))
        XCTAssertTrue(miningInv.resources.contains("skill-mining-jobs"))
        XCTAssertTrue(miningInv.resources.contains("skill-proposals"))
        XCTAssertFalse(miningInv.resources.contains("dashboard"))

        let propInv = LiveUpdates.invalidation(for: ServerEvent(type: "skill_proposal.updated", ids: ["p-2"]))
        XCTAssertTrue(propInv.resources.contains("skill-proposals"))
        XCTAssertTrue(propInv.resources.contains("active-skills"))
        XCTAssertTrue(propInv.resources.contains("inbox"))
    }
}
