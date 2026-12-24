import Foundation
import VesperClient

/// Pure formatting, validation, and display helpers for microVM dynamic
/// dependencies, runtime capability approvals, and the shared host Nix cache.
public enum VMDepsDisplay {
    /// Human-readable byte formatter (e.g., "0 B", "420 MB", "1.8 GB").
    public static func formatBytes(_ bytes: Int) -> String {
        enTlVmFormatBytes(bytes: Int64(bytes))
    }

    /// Friendly display title for a microVM runtime capability key.
    public static func capabilityLabel(_ capability: String) -> String {
        enTlVmCapabilityInfo(capability: capability).label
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
