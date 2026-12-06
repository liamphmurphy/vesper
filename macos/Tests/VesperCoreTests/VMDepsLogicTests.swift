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

        let visible = VMDepsDisplay.visibleChatRequests([installedReq, pendingReq])
        XCTAssertEqual(visible.first?.id, "req-1")
        XCTAssertEqual(visible.count, 2)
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
}
