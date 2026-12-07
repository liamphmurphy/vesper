import Foundation
import VesperClient

/// Pure formatting, validation, and display helpers for microVM dynamic
/// dependencies, runtime capability approvals, and the shared host Nix cache.
public enum VMDepsDisplay {
    /// Human-readable byte formatter (e.g., "0 B", "420 MB", "1.8 GB").
    public static func formatBytes(_ bytes: Int) -> String {
        enTlVmFormatBytes(bytes: Int64(bytes))
    }

    /// Formats cache hit rate from hits/misses ("—" when no traffic yet).
    public static func formatHitRate(hits: Int, misses: Int) -> String {
        enTlVmFormatHitRate(hits: Int64(hits), misses: Int64(misses))
    }

    /// Overall pull-through cache hit rate across all buckets.
    public static func overallHitRate(buckets: [API.RunnerCacheBucket]) -> String {
        let hits = buckets.reduce(0) { $0 + $1.hits }
        let misses = buckets.reduce(0) { $0 + $1.misses }
        return formatHitRate(hits: hits, misses: misses)
    }

    /// Bucket display name for Settings -> Runners storage bar & legend.
    public static func bucketLabel(_ kind: String) -> String {
        enTlVmBucketLabel(kind: kind)
    }

    /// Friendly display title for a microVM runtime capability key.
    public static func capabilityLabel(_ capability: String) -> String {
        enTlVmCapabilityInfo(capability: capability).label
    }

    /// Compact badge label for a runtime capability.
    public static func capabilityShortBadge(_ capability: String) -> String {
        enTlVmCapabilityInfo(capability: capability).shortBadge
    }

    /// SF Symbol name representing a runtime capability.
    public static func capabilityIcon(_ capability: String) -> String {
        enTlVmCapabilityInfo(capability: capability).icon
    }

    /// Short description of a runtime capability's security boundary.
    public static func capabilityDescription(_ capability: String) -> String {
        enTlVmCapabilityInfo(capability: capability).description
    }

    /// Strips optional `nixpkgs#` prefix, trims whitespace, and validates a safe Nix attribute path.
    public static func normalizeNixAttr(_ raw: String) -> String? {
        enTlVmNormalizeNixAttr(raw: raw)
    }

    /// Extracts the short commit hash from a `github:NixOS/nixpkgs/<rev>` flake reference.
    public static func shortFlakeRev(_ flakeRef: String) -> String {
        enTlVmShortFlakeRev(flakeRef: flakeRef)
    }

    /// Human-readable cadence label for a workspace nixpkgs refresh interval.
    public static func cadenceLabel(days: Int) -> String {
        enTlVmCadenceLabel(days: Int64(days))
    }

    /// Summary line describing auto-update cadence and when the pin was last checked.
    public static func pinStatusSummary(
        autoUpdate: Bool,
        refreshIntervalDays: Int,
        pinnedAt: String?,
        now: Date = Date()
    ) -> String {
        let nowMs = Int64((now.timeIntervalSince1970 * 1000.0).rounded())
        return enTlVmPinStatusSummary(
            autoUpdate: autoUpdate,
            refreshIntervalDays: Int64(refreshIntervalDays),
            pinnedAt: pinnedAt,
            nowEpochMs: nowMs
        )
    }

    /// Friendly display label for a runner cache job row (supports single or comma-batched pre-warms).
    public static func jobDisplayTitle(op: String, target: String) -> String {
        enTlVmJobDisplayTitle(op: op, target: target)
    }

    /// Human-readable label for a decision scope on a settled card or grant.
    public static func scopeBadge(_ scope: String) -> String {
        enTlVmScopeBadge(scope: scope)
    }

    /// Formats duration in ms for install receipts ("0.4s", "12ms", "1m 14s").
    public static func formatDuration(ms: Int?) -> String? {
        enTlVmFormatDuration(ms: ms.map(Int64.init))
    }

    /// Requests that should appear in the bottom chat proposals dock: only active
    /// (pending/approved/installing) requests that need attention or are in progress.
    /// Settled requests render inline on the turn that triggered them via `placeSettledRequests`.
    public static func visibleChatRequests(_ requests: [API.VMDependencyRequest]) -> [API.VMDependencyRequest] {
        requests.filter {
            $0.state == .pending || $0.state == .approved || $0.state == .installing
        }
    }

    /// UserDefaults key storing dismissed inline VM dependency receipt request IDs.
    public static let dismissedReceiptsDefaultsKey = "VesperDismissedVMDepReceipts"

    /// Parses a stored JSON array of dismissed VM dependency request IDs (oldest first).
    public static func parseDismissedReceiptIds(_ raw: String?) -> [String] {
        enTlVmParseDismissedReceiptIds(raw: raw)
    }

    /// Encodes dismissed VM dependency request IDs as a bounded JSON array (most recent kept).
    public static func encodeDismissedReceiptIds(_ ids: [String], limit: Int = 500) -> String {
        enTlVmEncodeDismissedReceiptIds(ids: ids, limit: Int64(limit))
    }

    /// Appends a dismissed request ID, preserving recency order and bounding storage size.
    public static func addingDismissedReceiptId(
        _ id: String,
        to existing: [String],
        limit: Int = 500
    ) -> [String] {
        enTlVmAddingDismissedReceiptId(id: id, existing: existing, limit: Int64(limit))
    }

    /// Where settled microVM dependency receipt chips sit in the chat transcript.
    public struct PlacedReceipts: Equatable, Sendable {
        /// Shown inline inside the assistant turn that requested the package/capability.
        public var byMessage: [String: [API.VMDependencyRequest]] = [:]
        /// Shown right after this user message when a turn ended without an assistant reply.
        public var afterMessage: [String: [API.VMDependencyRequest]] = [:]
        /// Shown with the currently running turn's live activity before its reply lands.
        public var live: [API.VMDependencyRequest] = []
        /// Settled requests falling after the last loaded message while idle.
        public var trailing: [API.VMDependencyRequest] = []

        public init() {}
    }

    private static func rustKind(_ kind: API.VMDependencyKind) -> String {
        switch kind {
        case .capability: "capability"
        case .spacePackages: "space_packages"
        default: "nix_packages"
        }
    }

    private static func rustState(_ state: API.VMDependencyState) -> String {
        switch state {
        case .installed: "installed"
        case .denied: "denied"
        case .failed: "failed"
        default: state.rawValue
        }
    }

    /// Anchors each non-dismissed settled VM dependency request (`installed`, `denied`, `failed`)
    /// onto the turn that triggered it so receipts scroll away naturally instead of sticking to
    /// the bottom of the chat.
    public static func placeSettledRequests<M: ChatPushAnchorMessage>(
        _ requests: [API.VMDependencyRequest],
        messages: [M],
        dismissedIds: Set<String>,
        running: Bool,
        currentRunId: String?,
        hasMore: Bool
    ) -> PlacedReceipts {
        var placed = PlacedReceipts()
        guard !requests.isEmpty else { return placed }

        let reqById = Dictionary(requests.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let reqs = requests.map {
            EnTlVmSettledRequest(
                id: $0.id,
                state: rustState($0.state),
                createdAt: $0.createdAt,
                completedAt: $0.completedAt,
                runId: $0.runId
            )
        }
        let msgs = messages.map {
            EnTlVmAnchorMessage(
                id: $0.id,
                isUser: $0.isUser,
                isAssistant: $0.isAssistant,
                createdAt: $0.createdAt,
                runId: $0.runId,
                turnSeq: $0.turnSeq.map(Int64.init)
            )
        }
        let out = enTlVmPlaceSettledRequests(
            requests: reqs,
            messages: msgs,
            dismissedIds: Array(dismissedIds),
            running: running,
            currentRunId: currentRunId,
            hasMore: hasMore
        )
        for (msgId, ids) in out.byMessage {
            let resolved = ids.compactMap { reqById[$0] }
            if !resolved.isEmpty { placed.byMessage[msgId] = resolved }
        }
        for (msgId, ids) in out.afterMessage {
            let resolved = ids.compactMap { reqById[$0] }
            if !resolved.isEmpty { placed.afterMessage[msgId] = resolved }
        }
        placed.live = out.live.compactMap { reqById[$0] }
        placed.trailing = out.trailing.compactMap { reqById[$0] }
        return placed
    }

    /// Maps a package's cache state string to a compact badge ("cached" or "fetch"), omitting unknown states.
    public static func cacheStateLabel(_ raw: String?) -> String? {
        enTlVmCacheStateLabel(raw: raw)
    }

    /// Short leading verb for an inline settled receipt chip.
    public static func receiptVerb(for request: API.VMDependencyRequest) -> String {
        enTlVmReceiptVerb(kind: rustKind(request.kind), state: rustState(request.state))
    }

    /// Compact subject text for an inline settled receipt chip (e.g. `hyperfine`, `rustc, cargo +2`, `Docker`).
    public static func receiptSubject(for request: API.VMDependencyRequest) -> String {
        enTlVmReceiptSubject(
            kind: rustKind(request.kind),
            capability: request.capability,
            packages: request.packages
        )
    }

    /// Aggregate cache summary ("cached" / "fetch") for a settled Nix package install receipt.
    public static func receiptCacheSummary(for request: API.VMDependencyRequest) -> String? {
        enTlVmReceiptCacheSummary(
            kind: rustKind(request.kind),
            state: rustState(request.state),
            cacheHits: request.progress.cacheHits.map(Int64.init),
            cacheMisses: request.progress.cacheMisses.map(Int64.init),
            packageCacheStates: (request.progress.packages ?? []).map(\.cacheState)
        )
    }

    /// Compact dot-separated metadata tail for an inline receipt chip (e.g. `fetch · This chat · 838ms`).
    public static func receiptMetaSummary(for request: API.VMDependencyRequest) -> String {
        enTlVmReceiptMetaSummary(
            kind: rustKind(request.kind),
            state: rustState(request.state),
            decisionScope: request.decisionScope,
            durationMs: request.progress.durationMs.map(Int64.init),
            cacheHits: request.progress.cacheHits.map(Int64.init),
            cacheMisses: request.progress.cacheMisses.map(Int64.init),
            packageCacheStates: (request.progress.packages ?? []).map(\.cacheState)
        )
    }

    /// Summary for the compact `microVM · N pkgs` chat header status pill.
    public struct HeaderPillSummary: Equatable, Sendable {
        public let packages: [API.ChatVMGrant]
        public let capabilities: [API.ChatVMGrant]
        public let pendingCount: Int
        public let label: String
    }

    public static func headerPillSummary(response: API.ChatVMDependenciesResponse?) -> HeaderPillSummary? {
        guard let response else { return nil }
        let pkgs = response.grants.filter { $0.kind == .nixPackage }
        let caps = response.grants.filter { $0.kind == .capability }
        let pending = response.requests.filter { $0.state == .pending || $0.state == .installing }.count
        guard let label = enTlVmHeaderPillLabel(
            packageCount: Int64(pkgs.count),
            capabilityValues: caps.map(\.value),
            pendingCount: Int64(pending)
        ) else { return nil }
        return HeaderPillSummary(
            packages: pkgs,
            capabilities: caps,
            pendingCount: pending,
            label: label
        )
    }

    /// Prompt sent to a Space persona when the person clicks "Auto-detect packages"
    /// in Space settings so the persona inspects the Space's repos/context and
    /// proposes pinned nixpkgs packages via `propose_space_packages`.
    public static func spaceAutoDetectPrompt(
        spaceName: String,
        repoUrls: [String],
        existingPackages: [String]
    ) -> String {
        var lines: [String] = []
        if repoUrls.isEmpty {
            lines.append("Help me determine the Space-level Nix code dependencies for \"\(spaceName)\" so every microVM in this Space shares the exact same toolchain.")
            lines.append("Inspect the Space's instructions, linked Knowledge, and `list_installed_packages`, then call `propose_space_packages` with the pinned nixpkgs attribute names we should configure (or ask me what languages/tools we'll use here first if it isn't clear).")
        } else {
            let repoList = repoUrls.joined(separator: ", ")
            lines.append("Inspect the repositories in \"\(spaceName)\" (\(repoList)) to determine the Space-level Nix code dependencies so every microVM in this Space shares the exact same toolchain without dependency drift.")
            lines.append("Check build/toolchain manifests (such as `Cargo.toml`, `go.mod`, `package.json`, `pyproject.toml`, `flake.nix`, `Makefile`, `Dockerfile`, CI workflows) and call `list_installed_packages` to see what's already installed or configured.")
            lines.append("Then call `propose_space_packages` with the exact pinned nixpkgs attribute names (e.g. `rustc`, `cargo`, `go`, `pkg-config`) and a concise reason explaining what each package is needed for.")
        }
        if !existingPackages.isEmpty {
            lines.append("Currently configured Space packages: \(existingPackages.joined(separator: ", ")). Keep any that are still needed and propose additions or removals if anything is missing or stale.")
        }
        return lines.joined(separator: "\n\n")
    }
}
