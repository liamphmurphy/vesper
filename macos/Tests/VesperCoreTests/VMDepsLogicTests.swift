import XCTest
@testable import VesperCore

final class VMDepsLogicTests: XCTestCase {
    func testFormatBytesAndHitRate() {
        XCTAssertEqual(VMDepsDisplay.formatBytes(0), "0 B")
        XCTAssertEqual(VMDepsDisplay.formatBytes(512), "512 B")
        XCTAssertEqual(VMDepsDisplay.formatBytes(1_536), "1.5 KB")
        XCTAssertEqual(VMDepsDisplay.formatBytes(420 * 1024 * 1024), "420 MB")
        XCTAssertEqual(VMDepsDisplay.formatBytes(2 * 1024 * 1024 * 1024), "2.0 GB")

        XCTAssertEqual(VMDepsDisplay.formatHitRate(hits: 0, misses: 0), "\u{2014}")
        XCTAssertEqual(VMDepsDisplay.formatHitRate(hits: 94, misses: 6), "94%")
        XCTAssertEqual(
            VMDepsDisplay.overallHitRate(buckets: [
                API.RunnerCacheBucket(bytes: 100, hitRate: 0.9, hits: 9, kind: "nix", misses: 1, objects: 10, routePath: "/nix"),
                API.RunnerCacheBucket(bytes: 50, hitRate: 0.5, hits: 1, kind: "oci", misses: 1, objects: 2, routePath: "/oci"),
            ]),
            "83%"
        )
    }

    func testNormalizeNixAttrAndShortFlakeRev() {
        XCTAssertEqual(VMDepsDisplay.normalizeNixAttr("nixpkgs#rustc"), "rustc")
        XCTAssertEqual(VMDepsDisplay.normalizeNixAttr("  python3Packages.numpy "), "python3Packages.numpy")
        XCTAssertNil(VMDepsDisplay.normalizeNixAttr(""))
        XCTAssertNil(VMDepsDisplay.normalizeNixAttr("../escape"))
        XCTAssertNil(VMDepsDisplay.normalizeNixAttr("rustc; rm -rf /"))
        XCTAssertNil(VMDepsDisplay.normalizeNixAttr("-badflag"))

        XCTAssertEqual(
            VMDepsDisplay.shortFlakeRev("github:NixOS/nixpkgs/20075955deac2583bb12f07c51c2aeb157f4b2f0"),
            "20075955de"
        )
    }

    func testHeaderPillSummaryAndVisibleRequests() {
        let pendingReq = API.VMDependencyRequest(
            capability: "",
            chatId: "chat-1",
            createdAt: "2026-12-05T00:00:00Z",
            decisionScope: "",
            flakeRef: "github:NixOS/nixpkgs/20075955deac2583bb12f07c51c2aeb157f4b2f0",
            id: "req-1",
            kind: .nixPackages,
            packages: ["rustc", "cargo"],
            progress: API.VMDependencyProgress(),
            reason: "Run cargo test",
            repoKey: "github.com/acme/demo",
            state: .pending
        )
        let installedReq = API.VMDependencyRequest(
            capability: "vm:docker",
            chatId: "chat-1",
            createdAt: "2026-12-05T00:01:00Z",
            decisionScope: "chat",
            flakeRef: "",
            id: "req-2",
            kind: .capability,
            packages: [],
            progress: API.VMDependencyProgress(durationMs: 400, message: "Enabled Docker"),
            reason: "Run Testcontainers",
            repoKey: "",
            state: .installed
        )

        XCTAssertTrue(ChatCardDisplay.hasPendingChatApprovals(
            toolApprovals: [],
            connectorApprovals: [],
            secretApprovals: [],
            vmDepRequests: [pendingReq, installedReq]
        ))
        XCTAssertFalse(ChatCardDisplay.hasPendingChatApprovals(
            toolApprovals: [],
            connectorApprovals: [],
            secretApprovals: [],
            vmDepRequests: [installedReq]
        ))

        let resp = API.ChatVMDependenciesResponse(
            flakeRef: "github:NixOS/nixpkgs/20075955deac2583bb12f07c51c2aeb157f4b2f0",
            grants: [
                API.ChatVMGrant(grantedAt: "2026-12-05T00:00:00Z", kind: .nixPackage, scope: "once", value: "rustc"),
                API.ChatVMGrant(grantedAt: "2026-12-05T00:00:00Z", kind: .nixPackage, scope: "toolbox", value: "jq"),
                API.ChatVMGrant(grantedAt: "2026-12-05T00:01:00Z", kind: .capability, scope: "chat", value: "vm:docker"),
            ],
            requests: [pendingReq, installedReq],
            shortRev: "20075955de",
            toolbox: ["jq"]
        )
        let pill = VMDepsDisplay.headerPillSummary(response: resp)
        XCTAssertEqual(pill?.packages.count, 2)
        XCTAssertEqual(pill?.capabilities.count, 1)
        XCTAssertEqual(pill?.pendingCount, 1)
        XCTAssertEqual(pill?.label, "microVM · 2 pkgs · Docker")

        // Only active (pending/approved/installing) requests stay in the bottom proposals dock;
        // settled receipts render inline on their turn via `placeSettledRequests`.
        let visible = VMDepsDisplay.visibleChatRequests([installedReq, pendingReq])
        XCTAssertEqual(visible.map(\.id), ["req-1"])
    }

    func testInboxTouchIdAndLiveUpdatesIntegration() {
        XCTAssertEqual(InboxLogic.vmDepApprovalId("vm_dep_approval:abc-123"), "abc-123")
        XCTAssertNil(InboxLogic.vmDepApprovalId("connector_approval:abc-123"))
        XCTAssertEqual(InboxLogic.kind("vm_dep_approval").label, "VM Deps")
        XCTAssertEqual(InboxLogic.kind("vm_dep_approval").tone, .human)
        XCTAssertEqual(InboxLogic.openLabel(kind: "vm_dep_approval"), "Review \u{2197}")
        XCTAssertEqual(InboxTray.kindRank("vm_dep_approval"), 0)

        XCTAssertEqual(Biometrics.touchIdReason(.vmCapabilities), "enable a microVM capability")
        XCTAssertEqual(NotificationLogic.touchIdScopeForKind("vm_dep_approval"), .vmCapabilities)
        XCTAssertTrue(NotificationKind.all.contains("vm_dep_approval"))

        let approvalInv = LiveUpdates.invalidation(for: ServerEvent(type: "approval.updated", ids: []))
        XCTAssertTrue(approvalInv.resources.contains("vm-deps"))
        XCTAssertTrue(approvalInv.resources.contains("chats"))

        let runnerInv = LiveUpdates.invalidation(for: ServerEvent(type: "runner.updated", ids: []))
        XCTAssertTrue(runnerInv.resources.contains("vm-deps"))
    }

    func testCadencePinStatusSummaryAndJobDisplayTitle() {
        XCTAssertEqual(VMDepsDisplay.cadenceLabel(days: 7), "Weekly")
        XCTAssertEqual(VMDepsDisplay.cadenceLabel(days: 14), "Bi-weekly")
        XCTAssertEqual(VMDepsDisplay.cadenceLabel(days: 30), "Monthly")
        XCTAssertEqual(VMDepsDisplay.cadenceLabel(days: 21), "Every 21 days")

        let now = ISO8601DateFormatter().date(from: "2026-12-06T12:00:00Z")!
        XCTAssertEqual(
            VMDepsDisplay.pinStatusSummary(
                autoUpdate: true,
                refreshIntervalDays: 14,
                pinnedAt: "2026-12-03T12:00:00Z",
                now: now
            ),
            "Auto-updates bi-weekly · checked 3d ago"
        )
        XCTAssertEqual(
            VMDepsDisplay.pinStatusSummary(
                autoUpdate: true,
                refreshIntervalDays: 14,
                pinnedAt: nil,
                now: now
            ),
            "Auto-updates bi-weekly · pending first Hydra check"
        )
        XCTAssertEqual(
            VMDepsDisplay.pinStatusSummary(
                autoUpdate: false,
                refreshIntervalDays: 14,
                pinnedAt: "2026-12-06T10:00:00Z",
                now: now
            ),
            "Manual pin · auto-update paused · pinned 2h ago"
        )

        XCTAssertEqual(VMDepsDisplay.jobDisplayTitle(op: "prewarm_package", target: "rustc"), "Pre-warm rustc")
        XCTAssertEqual(
            VMDepsDisplay.jobDisplayTitle(op: "prewarm_package", target: "cargo,jq,rustc"),
            "Pre-warm 3 toolbox pkgs (cargo, jq, rustc)"
        )
        XCTAssertEqual(
            VMDepsDisplay.jobDisplayTitle(op: "prewarm_package", target: "cargo,ffmpeg,jq,ripgrep,rustc"),
            "Pre-warm 5 toolbox pkgs (cargo, ffmpeg, jq, +2)"
        )
        XCTAssertEqual(VMDepsDisplay.jobDisplayTitle(op: "prune_cache", target: "nix"), "Prune nix")
        XCTAssertEqual(VMDepsDisplay.jobDisplayTitle(op: "prune_cache", target: ""), "Prune all")
    }

    func testInlineReceiptPlacementDismissalAndFormatting() {
        struct MockAnchor: ChatPushAnchorMessage {
            let id: String
            let isUser: Bool
            let isAssistant: Bool
            let createdAt: String
            let runId: String?
            let turnSeq: Int?
        }

        func makeReq(
            id: String,
            createdAt: String,
            state: API.VMDependencyState = .installed,
            kind: API.VMDependencyKind = .nixPackages,
            packages: [String] = ["hyperfine"],
            capability: String = "",
            decisionScope: String = "once",
            runId: String? = "run-1",
            progress: API.VMDependencyProgress = API.VMDependencyProgress(durationMs: 838)
        ) -> API.VMDependencyRequest {
            API.VMDependencyRequest(
                capability: capability,
                chatId: "chat-1",
                createdAt: createdAt,
                decisionScope: decisionScope,
                flakeRef: "github:NixOS/nixpkgs/c555305170f8bdcc9d420912c04cdf3d6d61d08c",
                id: id,
                kind: kind,
                packages: packages,
                progress: progress,
                reason: "Test",
                repoKey: "github.com/liamphmurphy/vesper",
                runId: runId,
                state: state
            )
        }

        let messages = [
            MockAnchor(id: "u1", isUser: true, isAssistant: false, createdAt: "2026-12-06T13:30:00Z", runId: nil, turnSeq: nil),
            MockAnchor(id: "a1-open", isUser: false, isAssistant: true, createdAt: "2026-12-06T13:30:20Z", runId: "run-1", turnSeq: 1),
            MockAnchor(id: "a1-final", isUser: false, isAssistant: true, createdAt: "2026-12-06T13:30:30Z", runId: "run-1", turnSeq: 1),
            MockAnchor(id: "u2", isUser: true, isAssistant: false, createdAt: "2026-12-06T13:31:00Z", runId: nil, turnSeq: nil),
            MockAnchor(id: "u3", isUser: true, isAssistant: false, createdAt: "2026-12-06T13:32:00Z", runId: nil, turnSeq: nil),
            MockAnchor(id: "a3", isUser: false, isAssistant: true, createdAt: "2026-12-06T13:32:30Z", runId: "run-1", turnSeq: 3),
        ]

        // API returns newest-first; placement should sort oldest-first within each turn.
        let reqEarlier = makeReq(id: "r-old", createdAt: "2026-12-06T13:20:00Z", packages: ["oldpkg"])
        let reqTurn1First = makeReq(id: "r-t1-a", createdAt: "2026-12-06T13:30:05Z", packages: ["postgresql_17"])
        let reqTurn1Second = makeReq(id: "r-t1-b", createdAt: "2026-12-06T13:30:10Z", packages: ["protobuf"])
        let reqNoReplyTurn = makeReq(id: "r-u2", createdAt: "2026-12-06T13:31:15Z", state: .failed, packages: ["broken"])
        let reqTurn3 = makeReq(id: "r-t3", createdAt: "2026-12-06T13:32:10Z", packages: ["hyperfine"])
        let reqDismissed = makeReq(id: "r-dismissed", createdAt: "2026-12-06T13:32:12Z", packages: ["jq"])
        let reqPending = makeReq(id: "r-pending", createdAt: "2026-12-06T13:32:15Z", state: .pending, packages: ["fd"])
        let reqLive = makeReq(id: "r-live", createdAt: "2026-12-06T13:33:00Z", packages: ["ripgrep"])

        let all = [reqLive, reqPending, reqDismissed, reqTurn3, reqNoReplyTurn, reqTurn1Second, reqTurn1First, reqEarlier]

        // Running turn: r-live goes to .live; r-old hidden when hasMore == true; r-dismissed & r-pending excluded.
        let placedRunning = VMDepsDisplay.placeSettledRequests(
            all,
            messages: messages,
            dismissedIds: ["r-dismissed"],
            running: true,
            currentRunId: "run-1",
            hasMore: true
        )
        XCTAssertEqual(placedRunning.byMessage["a1-final"]?.map(\.id), ["r-t1-a", "r-t1-b"])
        XCTAssertNil(placedRunning.byMessage["a1-open"])
        XCTAssertEqual(placedRunning.afterMessage["u2"]?.map(\.id), ["r-u2"])
        XCTAssertEqual(placedRunning.byMessage["a3"]?.map(\.id), ["r-t3"])
        XCTAssertEqual(placedRunning.live.map(\.id), ["r-live"])
        XCTAssertTrue(placedRunning.trailing.isEmpty)

        // Idle turn: r-live falls into .trailing until its reply lands.
        let placedIdle = VMDepsDisplay.placeSettledRequests(
            all,
            messages: messages,
            dismissedIds: ["r-dismissed"],
            running: false,
            currentRunId: "run-1",
            hasMore: true
        )
        XCTAssertTrue(placedIdle.live.isEmpty)
        XCTAssertEqual(placedIdle.trailing.map(\.id), ["r-live"])

        // Active-only filter for bottom dock never includes settled requests.
        let activeOnly = VMDepsDisplay.visibleChatRequests(all)
        XCTAssertEqual(activeOnly.map(\.id), ["r-pending"])

        // Dismissal encoding/decoding deduplicates and bounds to newest `limit`.
        var dismissed: [String] = []
        dismissed = VMDepsDisplay.addingDismissedReceiptId("r1", to: dismissed, limit: 3)
        dismissed = VMDepsDisplay.addingDismissedReceiptId("r2", to: dismissed, limit: 3)
        dismissed = VMDepsDisplay.addingDismissedReceiptId("r3", to: dismissed, limit: 3)
        dismissed = VMDepsDisplay.addingDismissedReceiptId("r1", to: dismissed, limit: 3)
        XCTAssertEqual(dismissed, ["r2", "r3", "r1"])
        dismissed = VMDepsDisplay.addingDismissedReceiptId("r4", to: dismissed, limit: 3)
        XCTAssertEqual(dismissed, ["r3", "r1", "r4"])
        let encoded = VMDepsDisplay.encodeDismissedReceiptIds(dismissed, limit: 3)
        XCTAssertEqual(VMDepsDisplay.parseDismissedReceiptIds(encoded), ["r3", "r1", "r4"])
        XCTAssertEqual(VMDepsDisplay.parseDismissedReceiptIds("not-json"), [])

        // Cache state & receipt formatting helpers.
        XCTAssertEqual(VMDepsDisplay.cacheStateLabel("hit"), "cached")
        XCTAssertEqual(VMDepsDisplay.cacheStateLabel("miss"), "fetch")
        XCTAssertNil(VMDepsDisplay.cacheStateLabel("unknown"))
        XCTAssertNil(VMDepsDisplay.cacheStateLabel(nil))

        let missReq = makeReq(
            id: "r-miss",
            createdAt: "2026-12-06T13:32:10Z",
            packages: ["hyperfine"],
            decisionScope: "once",
            progress: API.VMDependencyProgress(
                cacheHits: 0,
                cacheMisses: 1,
                durationMs: 838,
                packages: [API.VMDependencyPackageProgress(cacheState: "miss", name: "hyperfine", status: "installed")]
            )
        )
        XCTAssertEqual(VMDepsDisplay.receiptVerb(for: missReq), "Installed")
        XCTAssertEqual(VMDepsDisplay.receiptSubject(for: missReq), "hyperfine")
        XCTAssertEqual(VMDepsDisplay.receiptCacheSummary(for: missReq), "fetch")
        XCTAssertEqual(VMDepsDisplay.receiptMetaSummary(for: missReq), "fetch · This chat · 838ms")

        let unknownCacheReq = makeReq(
            id: "r-unk",
            createdAt: "2026-12-06T13:32:10Z",
            packages: ["rustc", "cargo", "clippy", "rustfmt"],
            decisionScope: "repo",
            progress: API.VMDependencyProgress(
                durationMs: 189,
                packages: [API.VMDependencyPackageProgress(cacheState: "unknown", name: "rustc", status: "installed")]
            )
        )
        XCTAssertEqual(VMDepsDisplay.receiptSubject(for: unknownCacheReq), "rustc, cargo +2")
        XCTAssertNil(VMDepsDisplay.receiptCacheSummary(for: unknownCacheReq))
        XCTAssertEqual(VMDepsDisplay.receiptMetaSummary(for: unknownCacheReq), "Repo recipe · 189ms")

        let capReq = makeReq(
            id: "r-cap",
            createdAt: "2026-12-06T13:32:10Z",
            state: .installed,
            kind: .capability,
            packages: [],
            capability: "vm:docker",
            decisionScope: "chat",
            progress: API.VMDependencyProgress(durationMs: 250)
        )
        XCTAssertEqual(VMDepsDisplay.receiptVerb(for: capReq), "Enabled")
        XCTAssertEqual(VMDepsDisplay.receiptSubject(for: capReq), "Docker")
        XCTAssertEqual(VMDepsDisplay.receiptMetaSummary(for: capReq), "This chat · 250ms")
    }
}
