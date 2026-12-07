import Foundation
import VesperClient

// MARK: - Wire DTOs

fileprivate struct VMIntReq: Encodable {
    let value: Int
}

fileprivate struct VMOptIntReq: Encodable {
    let value: Int?
}

fileprivate struct VMStringReq: Encodable {
    let value: String
}

fileprivate struct VMOptStringReq: Encodable {
    let value: String?
}

fileprivate struct VMStringResp: Decodable {
    let value: String
}

fileprivate struct VMOptStringResp: Decodable {
    let value: String?
}

fileprivate struct VMHitRateReq: Encodable {
    let hits: Int
    let misses: Int
}

fileprivate struct VMCapabilityInfoResp: Decodable {
    let label: String
    let shortBadge: String
    let icon: String
    let description: String
}

fileprivate struct VMPinStatusReq: Encodable {
    let autoUpdate: Bool
    let refreshIntervalDays: Int
    let pinnedAt: String?
    let nowEpochMs: Int64
}

fileprivate struct VMJobTitleReq: Encodable {
    let op: String
    let target: String
}

fileprivate struct VMIdsResp: Decodable {
    let ids: [String]
}

fileprivate struct VMEncodeIdsReq: Encodable {
    let ids: [String]
    let limit: Int
}

fileprivate struct VMAddIdReq: Encodable {
    let id: String
    let existing: [String]
    let limit: Int
}

fileprivate struct VMSettledRequestWire: Encodable {
    let id: String
    let state: String
    let createdAt: String
    let completedAt: String?
    let runId: String?
}

fileprivate struct VMAnchorMessageWire: Encodable {
    let id: String
    let isUser: Bool
    let isAssistant: Bool
    let createdAt: String
    let runId: String?
    let turnSeq: Int?
}

fileprivate struct VMPlaceSettledReq: Encodable {
    let requests: [VMSettledRequestWire]
    let messages: [VMAnchorMessageWire]
    let dismissedIds: [String]
    let running: Bool
    let currentRunId: String?
    let hasMore: Bool
}

fileprivate struct VMPlacedReceiptIdsWire: Decodable {
    let byMessage: [String: [String]]
    let afterMessage: [String: [String]]
    let live: [String]
    let trailing: [String]
}

fileprivate struct VMReceiptVerbReq: Encodable {
    let kind: String
    let state: String
}

fileprivate struct VMReceiptSubjectReq: Encodable {
    let kind: String
    let capability: String
    let packages: [String]
}

fileprivate struct VMReceiptCacheReq: Encodable {
    let kind: String
    let state: String
    let cacheHits: Int?
    let cacheMisses: Int?
    let packageCacheStates: [String?]
}

fileprivate struct VMReceiptMetaReq: Encodable {
    let kind: String
    let state: String
    let decisionScope: String
    let durationMs: Int?
    let cacheHits: Int?
    let cacheMisses: Int?
    let packageCacheStates: [String?]
}

fileprivate struct VMHeaderPillReq: Encodable {
    let packageCount: Int
    let capabilityValues: [String]
    let pendingCount: Int
}

/// Pure formatting, validation, and display helpers for microVM dynamic
/// dependencies, runtime capability approvals, and the shared host Nix cache.
public enum VMDepsDisplay {
    /// Human-readable byte formatter (e.g., "0 B", "420 MB", "1.8 GB").
    public static func formatBytes(_ bytes: Int) -> String {
        let json = enToolsCall(
            op: "vm_deps.format_bytes",
            inputJson: RustBridge.encode(VMIntReq(value: bytes))
        )
        return RustBridge.decode(VMStringResp.self, from: json)?.value ?? "0 B"
    }

    /// Formats cache hit rate from hits/misses ("—" when no traffic yet).
    public static func formatHitRate(hits: Int, misses: Int) -> String {
        let json = enToolsCall(
            op: "vm_deps.format_hit_rate",
            inputJson: RustBridge.encode(VMHitRateReq(hits: hits, misses: misses))
        )
        return RustBridge.decode(VMStringResp.self, from: json)?.value ?? "\u{2014}"
    }

    /// Overall pull-through cache hit rate across all buckets.
    public static func overallHitRate(buckets: [API.RunnerCacheBucket]) -> String {
        let hits = buckets.reduce(0) { $0 + $1.hits }
        let misses = buckets.reduce(0) { $0 + $1.misses }
        return formatHitRate(hits: hits, misses: misses)
    }

    /// Bucket display name for Settings -> Runners storage bar & legend.
    public static func bucketLabel(_ kind: String) -> String {
        let json = enToolsCall(
            op: "vm_deps.bucket_label",
            inputJson: RustBridge.encode(VMStringReq(value: kind))
        )
        return RustBridge.decode(VMStringResp.self, from: json)?.value ?? kind.uppercased()
    }

    private static func capabilityInfo(_ capability: String) -> VMCapabilityInfoResp {
        let json = enToolsCall(
            op: "vm_deps.capability_info",
            inputJson: RustBridge.encode(VMStringReq(value: capability))
        )
        return RustBridge.decode(
            VMCapabilityInfoResp.self,
            from: json,
            fallback: VMCapabilityInfoResp(
                label: capability,
                shortBadge: capability,
                icon: "cpu",
                description: "Enables an opt-in microVM runtime capability."
            )
        )
    }

    /// Friendly display title for a microVM runtime capability key.
    public static func capabilityLabel(_ capability: String) -> String {
        capabilityInfo(capability).label
    }

    /// Compact badge label for a runtime capability.
    public static func capabilityShortBadge(_ capability: String) -> String {
        capabilityInfo(capability).shortBadge
    }

    /// SF Symbol name representing a runtime capability.
    public static func capabilityIcon(_ capability: String) -> String {
        capabilityInfo(capability).icon
    }

    /// Short description of a runtime capability's security boundary.
    public static func capabilityDescription(_ capability: String) -> String {
        capabilityInfo(capability).description
    }

    /// Strips optional `nixpkgs#` prefix, trims whitespace, and validates a safe Nix attribute path.
    public static func normalizeNixAttr(_ raw: String) -> String? {
        let json = enToolsCall(
            op: "vm_deps.normalize_nix_attr",
            inputJson: RustBridge.encode(VMStringReq(value: raw))
        )
        return RustBridge.decode(VMOptStringResp.self, from: json)?.value
    }

    /// Extracts the short commit hash from a `github:NixOS/nixpkgs/<rev>` flake reference.
    public static func shortFlakeRev(_ flakeRef: String) -> String {
        let json = enToolsCall(
            op: "vm_deps.short_flake_rev",
            inputJson: RustBridge.encode(VMStringReq(value: flakeRef))
        )
        return RustBridge.decode(VMStringResp.self, from: json)?.value ?? flakeRef.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    /// Human-readable cadence label for a workspace nixpkgs refresh interval.
    public static func cadenceLabel(days: Int) -> String {
        let json = enToolsCall(
            op: "vm_deps.cadence_label",
            inputJson: RustBridge.encode(VMIntReq(value: days))
        )
        return RustBridge.decode(VMStringResp.self, from: json)?.value ?? "Every \(days) days"
    }

    /// Summary line describing auto-update cadence and when the pin was last checked.
    public static func pinStatusSummary(
        autoUpdate: Bool,
        refreshIntervalDays: Int,
        pinnedAt: String?,
        now: Date = Date()
    ) -> String {
        let nowMs = Int64((now.timeIntervalSince1970 * 1000.0).rounded())
        let req = VMPinStatusReq(
            autoUpdate: autoUpdate,
            refreshIntervalDays: refreshIntervalDays,
            pinnedAt: pinnedAt,
            nowEpochMs: nowMs
        )
        let json = enToolsCall(op: "vm_deps.pin_status_summary", inputJson: RustBridge.encode(req))
        return RustBridge.decode(VMStringResp.self, from: json)?.value ?? ""
    }

    /// Friendly display label for a runner cache job row (supports single or comma-batched pre-warms).
    public static func jobDisplayTitle(op: String, target: String) -> String {
        let json = enToolsCall(
            op: "vm_deps.job_display_title",
            inputJson: RustBridge.encode(VMJobTitleReq(op: op, target: target))
        )
        return RustBridge.decode(VMStringResp.self, from: json)?.value ?? "Prune all"
    }

    /// Human-readable label for a decision scope on a settled card or grant.
    public static func scopeBadge(_ scope: String) -> String {
        let json = enToolsCall(
            op: "vm_deps.scope_badge",
            inputJson: RustBridge.encode(VMStringReq(value: scope))
        )
        return RustBridge.decode(VMStringResp.self, from: json)?.value ?? scope
    }

    /// Formats duration in ms for install receipts ("0.4s", "12ms", "1m 14s").
    public static func formatDuration(ms: Int?) -> String? {
        let json = enToolsCall(
            op: "vm_deps.format_duration",
            inputJson: RustBridge.encode(VMOptIntReq(value: ms))
        )
        return RustBridge.decode(VMOptStringResp.self, from: json)?.value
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
        let json = enToolsCall(
            op: "vm_deps.parse_dismissed_receipt_ids",
            inputJson: RustBridge.encode(VMOptStringReq(value: raw))
        )
        return RustBridge.decode(VMIdsResp.self, from: json)?.ids ?? []
    }

    /// Encodes dismissed VM dependency request IDs as a bounded JSON array (most recent kept).
    public static func encodeDismissedReceiptIds(_ ids: [String], limit: Int = 500) -> String {
        let json = enToolsCall(
            op: "vm_deps.encode_dismissed_receipt_ids",
            inputJson: RustBridge.encode(VMEncodeIdsReq(ids: ids, limit: limit))
        )
        return RustBridge.decode(VMStringResp.self, from: json)?.value ?? "[]"
    }

    /// Appends a dismissed request ID, preserving recency order and bounding storage size.
    public static func addingDismissedReceiptId(
        _ id: String,
        to existing: [String],
        limit: Int = 500
    ) -> [String] {
        let json = enToolsCall(
            op: "vm_deps.adding_dismissed_receipt_id",
            inputJson: RustBridge.encode(VMAddIdReq(id: id, existing: existing, limit: limit))
        )
        return RustBridge.decode(VMIdsResp.self, from: json)?.ids ?? existing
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

    private static func wireKind(_ kind: API.VMDependencyKind) -> String {
        kind == .capability ? "capability" : "nix_packages"
    }

    private static func wireState(_ state: API.VMDependencyState) -> String {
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
        let reqWire = requests.map {
            VMSettledRequestWire(
                id: $0.id,
                state: wireState($0.state),
                createdAt: $0.createdAt,
                completedAt: $0.completedAt,
                runId: $0.runId
            )
        }
        let msgWire = messages.map {
            VMAnchorMessageWire(
                id: $0.id,
                isUser: $0.isUser,
                isAssistant: $0.isAssistant,
                createdAt: $0.createdAt,
                runId: $0.runId,
                turnSeq: $0.turnSeq
            )
        }
        let payload = VMPlaceSettledReq(
            requests: reqWire,
            messages: msgWire,
            dismissedIds: Array(dismissedIds),
            running: running,
            currentRunId: currentRunId,
            hasMore: hasMore
        )
        let json = enToolsCall(op: "vm_deps.place_settled_requests", inputJson: RustBridge.encode(payload))
        guard let wire = RustBridge.decode(VMPlacedReceiptIdsWire.self, from: json) else { return placed }

        for (msgId, ids) in wire.byMessage {
            let resolved = ids.compactMap { reqById[$0] }
            if !resolved.isEmpty { placed.byMessage[msgId] = resolved }
        }
        for (msgId, ids) in wire.afterMessage {
            let resolved = ids.compactMap { reqById[$0] }
            if !resolved.isEmpty { placed.afterMessage[msgId] = resolved }
        }
        placed.live = wire.live.compactMap { reqById[$0] }
        placed.trailing = wire.trailing.compactMap { reqById[$0] }
        return placed
    }

    /// Maps a package's cache state string to a compact badge ("cached" or "fetch"), omitting unknown states.
    public static func cacheStateLabel(_ raw: String?) -> String? {
        let json = enToolsCall(
            op: "vm_deps.cache_state_label",
            inputJson: RustBridge.encode(VMOptStringReq(value: raw))
        )
        return RustBridge.decode(VMOptStringResp.self, from: json)?.value
    }

    /// Short leading verb for an inline settled receipt chip.
    public static func receiptVerb(for request: API.VMDependencyRequest) -> String {
        let req = VMReceiptVerbReq(kind: wireKind(request.kind), state: wireState(request.state))
        let json = enToolsCall(op: "vm_deps.receipt_verb", inputJson: RustBridge.encode(req))
        return RustBridge.decode(VMStringResp.self, from: json)?.value ?? request.state.rawValue.capitalized
    }

    /// Compact subject text for an inline settled receipt chip (e.g. `hyperfine`, `rustc, cargo +2`, `Docker`).
    public static func receiptSubject(for request: API.VMDependencyRequest) -> String {
        let req = VMReceiptSubjectReq(
            kind: wireKind(request.kind),
            capability: request.capability,
            packages: request.packages
        )
        let json = enToolsCall(op: "vm_deps.receipt_subject", inputJson: RustBridge.encode(req))
        return RustBridge.decode(VMStringResp.self, from: json)?.value ?? "package"
    }

    /// Aggregate cache summary ("cached" / "fetch") for a settled Nix package install receipt.
    public static func receiptCacheSummary(for request: API.VMDependencyRequest) -> String? {
        let req = VMReceiptCacheReq(
            kind: wireKind(request.kind),
            state: wireState(request.state),
            cacheHits: request.progress.cacheHits,
            cacheMisses: request.progress.cacheMisses,
            packageCacheStates: (request.progress.packages ?? []).map(\.cacheState)
        )
        let json = enToolsCall(op: "vm_deps.receipt_cache_summary", inputJson: RustBridge.encode(req))
        return RustBridge.decode(VMOptStringResp.self, from: json)?.value
    }

    /// Compact dot-separated metadata tail for an inline receipt chip (e.g. `fetch · This chat · 838ms`).
    public static func receiptMetaSummary(for request: API.VMDependencyRequest) -> String {
        let req = VMReceiptMetaReq(
            kind: wireKind(request.kind),
            state: wireState(request.state),
            decisionScope: request.decisionScope,
            durationMs: request.progress.durationMs,
            cacheHits: request.progress.cacheHits,
            cacheMisses: request.progress.cacheMisses,
            packageCacheStates: (request.progress.packages ?? []).map(\.cacheState)
        )
        let json = enToolsCall(op: "vm_deps.receipt_meta_summary", inputJson: RustBridge.encode(req))
        return RustBridge.decode(VMStringResp.self, from: json)?.value ?? ""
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
        let req = VMHeaderPillReq(
            packageCount: pkgs.count,
            capabilityValues: caps.map(\.value),
            pendingCount: pending
        )
        let json = enToolsCall(op: "vm_deps.header_pill_label", inputJson: RustBridge.encode(req))
        guard let label = RustBridge.decode(VMOptStringResp.self, from: json)?.value else { return nil }
        return HeaderPillSummary(
            packages: pkgs,
            capabilities: caps,
            pendingCount: pending,
            label: label
        )
    }
}
