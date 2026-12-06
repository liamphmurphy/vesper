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

    /// Requests that should appear in the chat proposals section: all active
    /// (pending/approved/installing) plus the most recent settled cards so the
    /// person sees install receipts or zero-prompt toolbox hits cleanly.
    public static func visibleChatRequests(_ requests: [API.VMDependencyRequest], recentSettledLimit: Int = 3) -> [API.VMDependencyRequest] {
        let active = requests.filter {
            $0.state == .pending || $0.state == .approved || $0.state == .installing
        }
        let settled = requests.filter {
            $0.state == .installed || $0.state == .denied || $0.state == .failed
        }
        return active + Array(settled.prefix(recentSettledLimit))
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
