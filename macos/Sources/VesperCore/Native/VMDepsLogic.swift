import Foundation

/// Pure formatting, validation, and display helpers for microVM dynamic
/// dependencies, runtime capability approvals, and the shared host Nix cache.
public enum VMDepsDisplay {
    /// Human-readable byte formatter (e.g., "0 B", "420 MB", "1.8 GB").
    public static func formatBytes(_ bytes: Int) -> String {
        if bytes <= 0 { return "0 B" }
        let units = ["B", "KB", "MB", "GB", "TB"]
        var val = Double(bytes)
        var idx = 0
        while val >= 1024 && idx < units.count - 1 {
            val /= 1024
            idx += 1
        }
        if idx == 0 { return "\(bytes) B" }
        if val >= 100 { return String(format: "%.0f %@", val, units[idx]) }
        return String(format: "%.1f %@", val, units[idx])
    }

    /// Formats cache hit rate from hits/misses ("—" when no traffic yet).
    public static func formatHitRate(hits: Int, misses: Int) -> String {
        let total = hits + misses
        guard total > 0 else { return "\u{2014}" }
        let pct = Int((Double(hits) / Double(total) * 100.0).rounded())
        return "\(pct)%"
    }

    /// Overall pull-through cache hit rate across all buckets.
    public static func overallHitRate(buckets: [API.RunnerCacheBucket]) -> String {
        let hits = buckets.reduce(0) { $0 + $1.hits }
        let misses = buckets.reduce(0) { $0 + $1.misses }
        return formatHitRate(hits: hits, misses: misses)
    }

    /// Bucket display name for Settings -> Runners storage bar & legend.
    public static func bucketLabel(_ kind: String) -> String {
        switch kind {
        case "nix": return "Nix store"
        case "oci": return "OCI images"
        case "gomod": return "Go modules"
        case "npm": return "npm cache"
        default: return kind.uppercased()
        }
    }

    /// Friendly display title for a microVM runtime capability key.
    public static func capabilityLabel(_ capability: String) -> String {
        switch capability {
        case "vm:docker": return "Sandboxed Docker"
        case "vm:unfree": return "Unfree Nix packages"
        case "vm:mac": return "macOS guest VM"
        default: return capability
        }
    }

    /// Compact badge label for a runtime capability.
    public static func capabilityShortBadge(_ capability: String) -> String {
        switch capability {
        case "vm:docker": return "Docker"
        case "vm:unfree": return "Unfree"
        case "vm:mac": return "macOS VM"
        default: return capability
        }
    }

    /// SF Symbol name representing a runtime capability.
    public static func capabilityIcon(_ capability: String) -> String {
        switch capability {
        case "vm:docker": return "shippingbox"
        case "vm:unfree": return "exclamationmark.shield"
        case "vm:mac": return "desktopcomputer"
        default: return "cpu"
        }
    }

    /// Short description of a runtime capability's security boundary.
    public static func capabilityDescription(_ capability: String) -> String {
        switch capability {
        case "vm:docker":
            return "Starts a per-turn filtered Docker API proxy (no privileged containers, no host mounts, torn down when the turn ends)."
        case "vm:unfree":
            return "Allows proprietary nixpkgs attributes (NIXPKGS_ALLOW_UNFREE=1) inside this microVM."
        case "vm:mac":
            return "Allows running builds/tests in the offline macOS guest VM via the mac CLI."
        default:
            return "Enables an opt-in microVM runtime capability."
        }
    }

    /// Strips optional `nixpkgs#` prefix, trims whitespace, and validates a safe Nix attribute path.
    public static func normalizeNixAttr(_ raw: String) -> String? {
        var s = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        if s.hasPrefix("nixpkgs#") {
            s = String(s.dropFirst("nixpkgs#".count))
        }
        guard !s.isEmpty, s.count <= 128 else { return nil }
        let pattern = #"^[A-Za-z0-9_+.-]+(\.[A-Za-z0-9_+.-]+)*$"#
        guard s.range(of: pattern, options: .regularExpression) != nil else { return nil }
        if s.contains("..") || s.hasPrefix("-") { return nil }
        return s
    }

    /// Extracts the short commit hash from a `github:NixOS/nixpkgs/<rev>` flake reference.
    public static func shortFlakeRev(_ flakeRef: String) -> String {
        let trimmed = flakeRef.trimmingCharacters(in: .whitespacesAndNewlines)
        if let last = trimmed.split(separator: "/").last, last.count >= 7 {
            return String(last.prefix(10))
        }
        return trimmed
    }

    /// Human-readable cadence label for a workspace nixpkgs refresh interval.
    public static func cadenceLabel(days: Int) -> String {
        switch days {
        case 7: return "Weekly"
        case 14: return "Bi-weekly"
        case 30: return "Monthly"
        default: return days <= 1 ? "Daily" : "Every \(days) days"
        }
    }

    /// Summary line describing auto-update cadence and when the pin was last checked.
    public static func pinStatusSummary(
        autoUpdate: Bool,
        refreshIntervalDays: Int,
        pinnedAt: String?,
        now: Date = Date()
    ) -> String {
        let age = pinnedAt.flatMap { relativeAge(fromISO8601: $0, now: now) }
        if autoUpdate {
            let cadence = cadenceLabel(days: refreshIntervalDays).lowercased()
            if let age {
                return "Auto-updates \(cadence) · checked \(age)"
            }
            return "Auto-updates \(cadence) · pending first Hydra check"
        }
        if let age {
            return "Manual pin · auto-update paused · pinned \(age)"
        }
        return "Manual pin · auto-update paused"
    }

    /// Friendly display label for a runner cache job row (supports single or comma-batched pre-warms).
    public static func jobDisplayTitle(op: String, target: String) -> String {
        if op == "prewarm_package" {
            let pkgs = target
                .split(separator: ",")
                .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
                .filter { !$0.isEmpty }
            if pkgs.isEmpty { return "Pre-warm toolbox" }
            if pkgs.count == 1 { return "Pre-warm \(pkgs[0])" }
            let preview = pkgs.prefix(3).joined(separator: ", ")
            let suffix = pkgs.count > 3 ? ", +\(pkgs.count - 3)" : ""
            return "Pre-warm \(pkgs.count) toolbox pkgs (\(preview)\(suffix))"
        }
        return "Prune \(target.isEmpty ? "all" : target)"
    }

    private static func relativeAge(fromISO8601 raw: String, now: Date) -> String? {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        let withFrac = ISO8601DateFormatter()
        withFrac.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        let plain = ISO8601DateFormatter()
        plain.formatOptions = [.withInternetDateTime]
        guard let date = withFrac.date(from: trimmed) ?? plain.date(from: trimmed) else {
            return nil
        }
        let elapsed = max(0, now.timeIntervalSince(date))
        if elapsed < 60 { return "just now" }
        if elapsed < 3600 { return "\(Int(elapsed / 60))m ago" }
        if elapsed < 86_400 { return "\(Int(elapsed / 3600))h ago" }
        return "\(Int(elapsed / 86_400))d ago"
    }

    /// Human-readable label for a decision scope on a settled card or grant.
    public static func scopeBadge(_ scope: String) -> String {
        switch scope {
        case "once": return "This chat"
        case "repo": return "Repo recipe"
        case "always": return "Workspace toolbox"
        case "toolbox": return "Toolbox cache"
        case "auto": return "Auto-allowed"
        case "chat": return "This chat"
        case "persona": return "Persona default"
        case "deny": return "Denied"
        default: return scope.isEmpty ? "" : scope
        }
    }

    /// Formats duration in ms for install receipts ("0.4s", "12ms", "1m 14s").
    public static func formatDuration(ms: Int?) -> String? {
        guard let ms, ms > 0 else { return nil }
        if ms < 1000 { return "\(ms)ms" }
        let secs = Double(ms) / 1000.0
        if secs < 60 { return String(format: "%.1fs", secs) }
        let mins = Int(secs) / 60
        let rem = Int(secs) % 60
        return "\(mins)m \(rem)s"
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
        guard let raw, !raw.isEmpty, let data = raw.data(using: .utf8),
              let ids = try? JSONDecoder().decode([String].self, from: data) else {
            return []
        }
        return deduplicatedTail(ids, limit: 500)
    }

    /// Encodes dismissed VM dependency request IDs as a bounded JSON array (most recent kept).
    public static func encodeDismissedReceiptIds(_ ids: [String], limit: Int = 500) -> String {
        let bounded = deduplicatedTail(ids, limit: max(1, limit))
        guard let data = try? JSONEncoder().encode(bounded),
              let str = String(data: data, encoding: .utf8) else {
            return "[]"
        }
        return str
    }

    /// Appends a dismissed request ID, preserving recency order and bounding storage size.
    public static func addingDismissedReceiptId(
        _ id: String,
        to existing: [String],
        limit: Int = 500
    ) -> [String] {
        let trimmed = id.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return deduplicatedTail(existing, limit: max(1, limit)) }
        var next = existing.filter { $0 != trimmed }
        next.append(trimmed)
        return deduplicatedTail(next, limit: max(1, limit))
    }

    private static func deduplicatedTail(_ ids: [String], limit: Int) -> [String] {
        var seen = Set<String>()
        var unique: [String] = []
        for raw in ids {
            let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !trimmed.isEmpty, seen.insert(trimmed).inserted else { continue }
            unique.append(trimmed)
        }
        if unique.count > limit {
            return Array(unique.suffix(limit))
        }
        return unique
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

        let settled = requests
            .filter {
                ($0.state == .installed || $0.state == .denied || $0.state == .failed)
                    && !dismissedIds.contains($0.id)
            }
            .sorted { lhs, rhs in
                let lDate = isoDate(lhs.createdAt)
                let rDate = isoDate(rhs.createdAt)
                if lDate != rDate {
                    return (lDate ?? .distantPast) < (rDate ?? .distantPast)
                }
                return lhs.id < rhs.id
            }
        guard !settled.isEmpty else { return placed }

        let messageDates = messages.map { isoDate($0.createdAt) }
        let firstAt = messageDates.first ?? nil
        let lastAt = messageDates.last ?? nil

        for request in settled {
            let requestAt = isoDate(request.createdAt) ?? request.completedAt.flatMap(isoDate)

            // When earlier messages aren't loaded yet, receipts before the loaded window stay hidden with them.
            if hasMore, let firstAt, let requestAt, requestAt < firstAt {
                continue
            }

            let afterLast: Bool
            if let lastAt, !messages.isEmpty {
                afterLast = requestAt.map { $0 >= lastAt } ?? false
            } else {
                afterLast = true
            }
            if running, request.runId == nil || request.runId == currentRunId, afterLast {
                placed.live.append(request)
                continue
            }

            guard let requestAt,
                  let idx = messageDates.firstIndex(where: { $0.map { $0 >= requestAt } ?? false })
            else {
                placed.trailing.append(request)
                continue
            }

            let anchor = messages[idx]
            if !anchor.isUser {
                // Opening lines share a turn with the final reply; attach to the turn's last assistant message.
                var end = idx
                while anchor.isAssistant, let runId = anchor.runId, end + 1 < messages.count,
                      messages[end + 1].isAssistant, messages[end + 1].runId == runId,
                      messages[end + 1].turnSeq == anchor.turnSeq {
                    end += 1
                }
                placed.byMessage[messages[end].id, default: []].append(request)
                continue
            }

            if idx == 0 {
                placed.afterMessage[messages[0].id, default: []].append(request)
            } else if !messages[idx - 1].isUser {
                placed.byMessage[messages[idx - 1].id, default: []].append(request)
            } else {
                placed.afterMessage[messages[idx - 1].id, default: []].append(request)
            }
        }
        return placed
    }

    private static func isoDate(_ raw: String) -> Date? {
        let d = parseISODate(raw)
        return d == .distantPast ? nil : d
    }

    /// Maps a package's cache state string to a compact badge ("cached" or "fetch"), omitting unknown states.
    public static func cacheStateLabel(_ raw: String?) -> String? {
        switch raw?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "hit": return "cached"
        case "miss": return "fetch"
        default: return nil
        }
    }

    /// Short leading verb for an inline settled receipt chip.
    public static func receiptVerb(for request: API.VMDependencyRequest) -> String {
        if request.kind == .capability {
            switch request.state {
            case .installed: return "Enabled"
            case .denied: return "Declined"
            case .failed: return "Failed"
            default: return request.state.rawValue.capitalized
            }
        }
        switch request.state {
        case .installed: return "Installed"
        case .denied: return "Declined"
        case .failed: return "Failed"
        default: return request.state.rawValue.capitalized
        }
    }

    /// Compact subject text for an inline settled receipt chip (e.g. `hyperfine`, `rustc, cargo +2`, `Docker`).
    public static func receiptSubject(for request: API.VMDependencyRequest) -> String {
        if request.kind == .capability {
            return capabilityShortBadge(request.capability)
        }
        let pkgs = request.packages
        guard !pkgs.isEmpty else { return "package" }
        if pkgs.count == 1 { return pkgs[0] }
        if pkgs.count == 2 { return "\(pkgs[0]), \(pkgs[1])" }
        return "\(pkgs[0]), \(pkgs[1]) +\(pkgs.count - 2)"
    }

    /// Aggregate cache summary ("cached" / "fetch") for a settled Nix package install receipt.
    public static func receiptCacheSummary(for request: API.VMDependencyRequest) -> String? {
        guard request.kind == .nixPackages, request.state == .installed else { return nil }
        let hits = request.progress.cacheHits ?? 0
        let misses = request.progress.cacheMisses ?? 0
        if misses > 0 { return "fetch" }
        if hits > 0 { return "cached" }
        let states = (request.progress.packages ?? []).compactMap { cacheStateLabel($0.cacheState) }
        if states.contains("fetch") { return "fetch" }
        if states.contains("cached") { return "cached" }
        return nil
    }

    /// Compact dot-separated metadata tail for an inline receipt chip (e.g. `fetch · This chat · 838ms`).
    public static func receiptMetaSummary(for request: API.VMDependencyRequest) -> String {
        var parts: [String] = []
        if let cache = receiptCacheSummary(for: request) {
            parts.append(cache)
        }
        let scope = scopeBadge(request.decisionScope)
        if !scope.isEmpty, request.state != .denied {
            parts.append(scope)
        }
        if let dur = formatDuration(ms: request.progress.durationMs) {
            parts.append(dur)
        }
        return parts.joined(separator: " · ")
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
        guard !pkgs.isEmpty || !caps.isEmpty || pending > 0 else { return nil }

        var parts: [String] = []
        if !pkgs.isEmpty {
            parts.append(pkgs.count == 1 ? "1 pkg" : "\(pkgs.count) pkgs")
        }
        if !caps.isEmpty {
            parts.append(caps.map { capabilityShortBadge($0.value) }.joined(separator: " + "))
        }
        if parts.isEmpty && pending > 0 {
            parts.append(pending == 1 ? "1 pending" : "\(pending) pending")
        }
        return HeaderPillSummary(
            packages: pkgs,
            capabilities: caps,
            pendingCount: pending,
            label: "microVM · " + parts.joined(separator: " · ")
        )
    }
}
