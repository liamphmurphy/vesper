import SwiftUI
import VesperCore

// MARK: - In-Chat MicroVM Dependency & Capability Approval Card

struct ChatVMDependencyCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let request: API.VMDependencyRequest
    @State private var busy = false
    @State private var errorMessage: String?

    var body: some View {
        let p = theme.palette
        let isCap = request.kind == .capability
        let who = request.persona?.name ?? "Assistant"
        let isPending = request.state == .pending
        let isWorking = request.state == .approved || request.state == .installing
        let isSettled = request.state == .installed || request.state == .denied || request.state == .failed || request.state == .expired

        VStack(alignment: .leading, spacing: 9) {
            // Header
            HStack(spacing: 8) {
                if let persona = request.persona {
                    WorkPersonaAvatarView(id: persona.id, handle: nil, name: persona.name, size: 20)
                } else {
                    Image(systemName: isCap ? VMDepsDisplay.capabilityIcon(request.capability) : "shippingbox.fill")
                        .font(.system(size: 13))
                        .foregroundStyle(headerIconColor)
                }

                Text(headlineText(who: who, isCap: isCap))
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    .foregroundStyle(p.text)
                    .lineLimit(2)

                Spacer(minLength: 8)

                if isCap && isPending {
                    TonePill(label: "Capability", tone: "human")
                }
                statePill
            }

            // Reason
            if !request.reason.isEmpty {
                Text(request.reason)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.secondaryText)
            }

            // Details box
            if isCap {
                capabilityDetailsBox
            } else {
                nixPackagesDetailsBox
            }

            // Working progress bar
            if isWorking {
                HStack(spacing: 8) {
                    ProgressView()
                        .controlSize(.small)
                    Text(request.progress.message ?? "Materializing via host Nix cache\u{2026}")
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.secondaryText)
                    Spacer()
                }
            }

            // Settled receipt line
            if isSettled {
                settledReceiptRow
            }

            // Action buttons when pending
            if isPending {
                if isCap {
                    HStack(spacing: 8) {
                        Button {
                            decide(.chat)
                        } label: {
                            HStack(spacing: 5) {
                                Image(systemName: "touchid")
                                    .font(.system(size: 11))
                                Text("Allow for chat")
                            }
                        }
                        .buttonStyle(.vesper(.approve))
                        .disabled(busy)

                        if let persona = request.persona {
                            Button("Allow for \(persona.name)") {
                                decide(.persona)
                            }
                            .buttonStyle(.vesper(.approveOutline))
                            .disabled(busy)
                        }

                        Button("Deny") {
                            decide(.deny)
                        }
                        .buttonStyle(.vesper(.danger))
                        .disabled(busy)
                    }
                } else {
                    FlowLayout(spacing: 8) {
                        Button("Allow once") {
                            decide(.once)
                        }
                        .buttonStyle(.vesper(.approve))
                        .disabled(busy)

                        if !request.repoKey.isEmpty {
                            Button("Allow for repo") {
                                decide(.repo)
                            }
                            .buttonStyle(.vesper(.approveOutline))
                            .disabled(busy)
                        }

                        Button("Always allow") {
                            decide(.always)
                        }
                        .buttonStyle(.vesper(.approveOutline))
                        .disabled(busy)

                        Button("Deny") {
                            decide(.deny)
                        }
                        .buttonStyle(.vesper(.danger))
                        .disabled(busy)
                    }
                }
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }
        }
        .padding(12)
        .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 10))
        .overlay(
            RoundedRectangle(cornerRadius: 10)
                .stroke(cardBorderColor, lineWidth: isPending ? 1.2 : 1)
        )
    }

    private var headerIconColor: Color {
        switch request.state {
        case .pending: return theme.swiftUIColor("state-human", fallback: .orange)
        case .installed: return theme.swiftUIColor("pill-done-fg", fallback: .green)
        case .failed: return theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        default: return theme.palette.accent
        }
    }

    private var cardBorderColor: Color {
        switch request.state {
        case .pending:
            return request.kind == .capability
                ? theme.swiftUIColor("state-human", fallback: .orange).opacity(0.6)
                : theme.palette.accent.opacity(0.45)
        case .failed:
            return theme.swiftUIColor("pill-blocked-fg", fallback: .red).opacity(0.55)
        default:
            return theme.palette.border
        }
    }

    @ViewBuilder
    private var statePill: some View {
        switch request.state {
        case .pending:
            TonePill(label: "Pending", tone: "human")
        case .approved, .installing:
            TonePill(label: "Syncing", tone: "info")
        case .installed:
            if request.decisionScope == "toolbox" || request.decisionScope == "auto" {
                TonePill(label: "Toolbox hit", tone: "done")
            } else {
                TonePill(label: "Installed", tone: "done")
            }
        case .denied:
            TonePill(label: "Denied", tone: "neutral")
        case .expired:
            TonePill(label: "Expired", tone: "neutral")
        case .failed:
            TonePill(label: "Failed", tone: "blocked")
        default:
            TonePill(label: request.state.rawValue, tone: "neutral")
        }
    }

    private func headlineText(who: String, isCap: Bool) -> String {
        if isCap {
            let capLabel = VMDepsDisplay.capabilityLabel(request.capability)
            switch request.state {
            case .installed: return "Enabled \(capLabel)"
            case .denied: return "Declined \(capLabel)"
            case .failed: return "Couldn\u{2019}t enable \(capLabel)"
            default: return "\(who) wants to enable \(capLabel)"
            }
        }
        let count = request.packages.count
        let noun = count == 1 ? (request.packages.first ?? "package") : "\(count) Nix packages"
        switch request.state {
        case .installed:
            if request.decisionScope == "toolbox" {
                return "Installed \(noun) from workspace toolbox"
            }
            return "Installed \(noun)"
        case .installing, .approved:
            return "Installing \(noun)\u{2026}"
        case .denied:
            return "Declined \(noun)"
        case .failed:
            return "Failed to install \(noun)"
        default:
            return "\(who) wants to install \(noun)"
        }
    }

    @ViewBuilder
    private var nixPackagesDetailsBox: some View {
        let p = theme.palette
        let pkgProgress = Dictionary(uniqueKeysWithValues: (request.progress.packages ?? []).map { ($0.name, $0) })

        VStack(alignment: .leading, spacing: 6) {
            FlowLayout(spacing: 6) {
                ForEach(request.packages, id: \.self) { pkg in
                    let prog = pkgProgress[pkg]
                    HStack(spacing: 5) {
                        if prog?.status == "syncing" {
                            ProgressView().controlSize(.mini)
                        } else if prog?.status == "installed" || request.state == .installed {
                            Image(systemName: "checkmark.circle.fill")
                                .font(.system(size: 10))
                                .foregroundStyle(theme.swiftUIColor("pill-done-fg", fallback: .green))
                        } else if prog?.status == "failed" {
                            Image(systemName: "xmark.circle.fill")
                                .font(.system(size: 10))
                                .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                        } else {
                            Image(systemName: "shippingbox")
                                .font(.system(size: 10))
                                .foregroundStyle(p.tertiaryText)
                        }

                        Text(pkg)
                            .font(.system(size: theme.pointSize(.mono), weight: .medium, design: .monospaced))
                            .foregroundStyle(p.text)

                        if let cache = prog?.cacheState, !cache.isEmpty {
                            Text(cache == "hit" ? "cached" : "fetch")
                                .font(.system(size: 9, weight: .medium))
                                .foregroundStyle(cache == "hit"
                                    ? theme.swiftUIColor("pill-done-fg", fallback: .green)
                                    : p.tertiaryText)
                        }
                    }
                    .padding(.horizontal, 8)
                    .padding(.vertical, 4)
                    .background(p.surface, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border.opacity(0.8)))
                }
            }

            HStack(spacing: 10) {
                if !request.flakeRef.isEmpty {
                    Label("nixpkgs \(VMDepsDisplay.shortFlakeRev(request.flakeRef))", systemImage: "pin")
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .foregroundStyle(p.tertiaryText)
                }
                if !request.repoKey.isEmpty {
                    Label(request.repoKey, systemImage: "folder")
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .foregroundStyle(p.tertiaryText)
                        .lineLimit(1)
                }
            }
        }
        .padding(8)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(p.background, in: RoundedRectangle(cornerRadius: 6))
        .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border.opacity(0.6)))
    }

    @ViewBuilder
    private var capabilityDetailsBox: some View {
        let p = theme.palette
        let notes = (request.boundaryNotes?.isEmpty == false)
            ? request.boundaryNotes!
            : [VMDepsDisplay.capabilityDescription(request.capability)]

        VStack(alignment: .leading, spacing: 5) {
            HStack(spacing: 6) {
                Image(systemName: VMDepsDisplay.capabilityIcon(request.capability))
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(theme.swiftUIColor("state-human", fallback: .orange))
                Text(request.capability)
                    .font(.system(size: theme.pointSize(.mono), weight: .semibold, design: .monospaced))
                    .foregroundStyle(p.text)
                Spacer()
                Text("Security boundary")
                    .font(.system(size: theme.pointSize(.micro), weight: .medium))
                    .foregroundStyle(p.tertiaryText)
            }
            ForEach(notes, id: \.self) { note in
                HStack(alignment: .top, spacing: 6) {
                    Text("\u{2022}")
                        .foregroundStyle(p.tertiaryText)
                    Text(note)
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.secondaryText)
                }
            }
        }
        .padding(9)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(p.background, in: RoundedRectangle(cornerRadius: 6))
        .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border.opacity(0.6)))
    }

    @ViewBuilder
    private var settledReceiptRow: some View {
        let p = theme.palette
        let scope = VMDepsDisplay.scopeBadge(request.decisionScope)
        let dur = VMDepsDisplay.formatDuration(ms: request.progress.durationMs)
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 8) {
                if !scope.isEmpty {
                    Text(scope)
                        .font(.system(size: theme.pointSize(.micro), weight: .medium))
                        .foregroundStyle(p.secondaryText)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(p.surface, in: Capsule())
                        .overlay(Capsule().stroke(p.border.opacity(0.7)))
                }
                if let dur {
                    Text(dur)
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .foregroundStyle(p.tertiaryText)
                }
                if let msg = request.progress.message, !msg.isEmpty {
                    Text(msg)
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.secondaryText)
                        .lineLimit(2)
                }
                Spacer()
            }
            if request.state == .failed, let err = request.progress.error, !err.isEmpty {
                Text(err)
                    .font(.system(size: theme.pointSize(.mono), design: .monospaced))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                    .textSelection(.enabled)
            }
        }
    }

    private func decide(_ decision: API.VMDependencyDecisionKind) {
        guard !busy else { return }
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            // Capabilities require Touch ID (when enabled); pinned Nix installs skip it.
            if request.kind == .capability, decision != .deny, let system = context.window()?.app.system {
                guard await system.confirmApproval(scope: .vmCapabilities) else {
                    errorMessage = "Touch ID wasn\u{2019}t confirmed."
                    return
                }
            }
            do {
                _ = try await context.store.mutate(
                    API.decideVMDependencyRequest(id: request.id, body: API.VMDependencyDecision(decision: decision)),
                    invalidating: QueryInvalidation(resources: ["chats", "vm-deps", "personas", "test-environments", "inbox", "bootstrap"])
                )
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }
}

// MARK: - Compact Chat Header MicroVM Status Pill + Popover

struct ChatVMHeaderPillView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let response: API.ChatVMDependenciesResponse
    let summary: VMDepsDisplay.HeaderPillSummary

    @State private var showPopover = false

    var body: some View {
        let p = theme.palette
        Button {
            showPopover.toggle()
        } label: {
            HStack(spacing: 5) {
                Circle()
                    .fill(summary.pendingCount > 0
                        ? theme.swiftUIColor("state-human", fallback: .orange)
                        : theme.swiftUIColor("pill-done-fg", fallback: .green))
                    .frame(width: 6, height: 6)
                Text(summary.label)
                    .font(.system(size: theme.pointSize(.micro), weight: .medium, design: .monospaced))
                    .foregroundStyle(p.secondaryText)
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 3)
            .background(p.surface, in: Capsule())
            .overlay(Capsule().stroke(p.border, lineWidth: 1))
        }
        .buttonStyle(.plain)
        .help("Inspect installed Nix packages and active microVM capabilities")
        .popover(isPresented: $showPopover, arrowEdge: .bottom) {
            popoverContent
        }
    }

    private var popoverContent: some View {
        let p = theme.palette
        return VStack(alignment: .leading, spacing: 12) {
            HStack {
                Label("MicroVM Environment", systemImage: "cpu")
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    .foregroundStyle(p.text)
                Spacer()
                Text(response.shortRev)
                    .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                    .foregroundStyle(p.tertiaryText)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(p.surface, in: Capsule())
            }

            if !summary.packages.isEmpty {
                VStack(alignment: .leading, spacing: 6) {
                    Text("INSTALLED NIX PACKAGES")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(p.tertiaryText)
                    ForEach(summary.packages, id: \.value) { grant in
                        HStack {
                            Text(grant.value)
                                .font(.system(size: theme.pointSize(.mono), design: .monospaced))
                                .foregroundStyle(p.text)
                            Spacer()
                            Text(VMDepsDisplay.scopeBadge(grant.scope))
                                .font(.system(size: theme.pointSize(.micro)))
                                .foregroundStyle(p.tertiaryText)
                        }
                    }
                }
            }

            if !summary.capabilities.isEmpty {
                VStack(alignment: .leading, spacing: 6) {
                    Text("ACTIVE CAPABILITIES")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(p.tertiaryText)
                    ForEach(summary.capabilities, id: \.value) { cap in
                        HStack(spacing: 6) {
                            Image(systemName: VMDepsDisplay.capabilityIcon(cap.value))
                                .font(.system(size: 11))
                                .foregroundStyle(theme.swiftUIColor("state-human", fallback: .orange))
                            Text(VMDepsDisplay.capabilityLabel(cap.value))
                                .font(.system(size: theme.pointSize(.small), weight: .medium))
                                .foregroundStyle(p.text)
                            Spacer()
                            Text(VMDepsDisplay.scopeBadge(cap.scope))
                                .font(.system(size: theme.pointSize(.micro)))
                                .foregroundStyle(p.tertiaryText)
                        }
                    }
                }
            }

            Divider()

            HStack {
                Text(response.flakeRef)
                    .font(.system(size: 10, design: .monospaced))
                    .foregroundStyle(p.tertiaryText)
                    .lineLimit(1)
                    .truncationMode(.middle)
                Spacer()
                Button("Manage cache \u{2197}") {
                    showPopover = false
                    context.window()?.app.aux.openSettings(destination: .pane(pane: .runners))
                }
                .buttonStyle(.link)
                .font(.system(size: theme.pointSize(.small)))
            }
        }
        .padding(14)
        .frame(width: 310)
        .background(p.background)
    }
}
