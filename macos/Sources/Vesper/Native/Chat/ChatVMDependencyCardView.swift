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
        let isSpaceProposal = request.kind == .spacePackages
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
                    Image(systemName: isCap ? VMDepsDisplay.capabilityIcon(request.capability) : (isSpaceProposal ? "square.stack.3d.up.fill" : "shippingbox.fill"))
                        .font(.system(size: 13))
                        .foregroundStyle(headerIconColor)
                }

                Text(headlineText(who: who, isCap: isCap, isSpaceProposal: isSpaceProposal))
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    .foregroundStyle(p.text)
                    .lineLimit(2)

                Spacer(minLength: 8)

                if isCap && isPending {
                    TonePill(label: "Capability", tone: "human")
                } else if isSpaceProposal && isPending {
                    TonePill(label: "Space toolchain", tone: "info")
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
            } else if isSpaceProposal {
                spacePackagesDetailsBox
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
                } else if isSpaceProposal {
                    HStack(spacing: 8) {
                        Button(request.spaceName.map { "Save to \($0)" } ?? "Save to space") {
                            decide(.space)
                        }
                        .buttonStyle(.vesper(.approve))
                        .disabled(busy)

                        Button("Decline") {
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

                        if request.spaceId != nil {
                            Button(request.spaceName.map { "Allow for \($0)" } ?? "Allow for space") {
                                decide(.space)
                            }
                            .buttonStyle(.vesper(.approveOutline))
                            .disabled(busy)
                        }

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
            if request.kind == .spacePackages {
                TonePill(label: "Saved", tone: "done")
            } else if request.decisionScope == "space" {
                TonePill(label: "Space toolchain", tone: "done")
            } else if request.decisionScope == "toolbox" || request.decisionScope == "auto" {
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

    private func headlineText(who: String, isCap: Bool, isSpaceProposal: Bool) -> String {
        if isCap {
            let capLabel = VMDepsDisplay.capabilityLabel(request.capability)
            switch request.state {
            case .installed: return "Enabled \(capLabel)"
            case .denied: return "Declined \(capLabel)"
            case .failed: return "Couldn\u{2019}t enable \(capLabel)"
            default: return "\(who) wants to enable \(capLabel)"
            }
        }
        if isSpaceProposal {
            let target = request.spaceName.map { " for \($0)" } ?? ""
            switch request.state {
            case .installed: return "Saved Space VM packages\(target)"
            case .denied: return "Declined Space VM packages\(target)"
            case .failed: return "Couldn\u{2019}t save Space VM packages\(target)"
            default: return "\(who) proposes Space VM packages\(target)"
            }
        }
        let count = request.packages.count
        let noun = count == 1 ? (request.packages.first ?? "package") : "\(count) Nix packages"
        switch request.state {
        case .installed:
            if request.decisionScope == "toolbox" {
                return "Installed \(noun) from workspace toolbox"
            }
            if request.decisionScope == "space" {
                return "Installed \(noun) from Space toolchain"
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
    private var spacePackagesDetailsBox: some View {
        let p = theme.palette
        let removed = request.removePackages ?? []
        let replaces = request.replacePackages == true

        VStack(alignment: .leading, spacing: 6) {
            if replaces {
                Text(request.packages.isEmpty ? "Clears existing Space VM packages" : "Replaces existing Space VM package list")
                    .font(.system(size: theme.pointSize(.micro), weight: .medium))
                    .foregroundStyle(theme.swiftUIColor("state-human", fallback: .orange))
            }

            if !request.packages.isEmpty || !removed.isEmpty {
                FlowLayout(spacing: 6) {
                    ForEach(request.packages, id: \.self) { pkg in
                        HStack(spacing: 4) {
                            Image(systemName: "plus.circle.fill")
                                .font(.system(size: 10))
                                .foregroundStyle(theme.swiftUIColor("pill-done-fg", fallback: .green))
                            Text(pkg)
                                .font(.system(size: theme.pointSize(.mono), weight: .medium, design: .monospaced))
                                .foregroundStyle(p.text)
                        }
                        .padding(.horizontal, 8)
                        .padding(.vertical, 4)
                        .background(p.surface, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border.opacity(0.8)))
                    }
                    ForEach(removed, id: \.self) { pkg in
                        HStack(spacing: 4) {
                            Image(systemName: "minus.circle.fill")
                                .font(.system(size: 10))
                                .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                            Text(pkg)
                                .font(.system(size: theme.pointSize(.mono), weight: .medium, design: .monospaced))
                                .foregroundStyle(p.secondaryText)
                                .strikethrough()
                        }
                        .padding(.horizontal, 8)
                        .padding(.vertical, 4)
                        .background(p.surface, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border.opacity(0.8)))
                    }
                }
            }

            HStack(spacing: 10) {
                if let spaceName = request.spaceName, !spaceName.isEmpty {
                    Label(spaceName, systemImage: "square.stack.3d.up")
                        .font(.system(size: theme.pointSize(.micro), weight: .medium))
                        .foregroundStyle(p.secondaryText)
                }
                if !request.flakeRef.isEmpty {
                    Label("nixpkgs \(VMDepsDisplay.shortFlakeRev(request.flakeRef))", systemImage: "pin")
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .foregroundStyle(p.tertiaryText)
                }
            }
        }
        .padding(8)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(p.background, in: RoundedRectangle(cornerRadius: 6))
        .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border.opacity(0.6)))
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

                        if let cacheLabel = VMDepsDisplay.cacheStateLabel(prog?.cacheState) {
                            Text(cacheLabel)
                                .font(.system(size: 9, weight: .medium))
                                .foregroundStyle(cacheLabel == "cached"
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
                    invalidating: QueryInvalidation(resources: ["chats", "chat-spaces", "spaces", "vm-deps", "personas", "test-environments", "inbox", "bootstrap"])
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

            if let spacePkgs = response.spacePackages, !spacePkgs.isEmpty {
                VStack(alignment: .leading, spacing: 6) {
                    Text("SPACE TOOLCHAIN")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(p.tertiaryText)
                    FlowLayout(spacing: 5) {
                        ForEach(spacePkgs, id: \.self) { pkg in
                            Text(pkg)
                                .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                                .foregroundStyle(p.text)
                                .padding(.horizontal, 6)
                                .padding(.vertical, 2)
                                .background(p.surface, in: Capsule())
                                .overlay(Capsule().stroke(p.border.opacity(0.8)))
                        }
                    }
                }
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

// MARK: - Inline Settled Turn Activity Chips (Scrolls With Turn)

/// Compact inline receipt chips anchored to the chat turn that installed Nix packages
/// or changed a microVM capability. Scrolls away with the conversation and supports
/// inspecting details in a popover or dismissing individual receipts.
struct ChatVMDependencyReceiptChipsView: View {
    let requests: [API.VMDependencyRequest]
    let onDismiss: (String) -> Void

    var body: some View {
        FlowLayout(spacing: 6) {
            ForEach(requests, id: \.id) { req in
                ChatVMDependencyReceiptChipView(request: req, onDismiss: onDismiss)
            }
        }
    }
}

private struct ChatVMDependencyReceiptChipView: View {
    @Environment(\.vesperTheme) private var theme

    let request: API.VMDependencyRequest
    let onDismiss: (String) -> Void

    @State private var showPopover = false
    @State private var isDismissHovered = false

    var body: some View {
        let p = theme.palette
        let verb = VMDepsDisplay.receiptVerb(for: request)
        let subject = VMDepsDisplay.receiptSubject(for: request)
        let meta = VMDepsDisplay.receiptMetaSummary(for: request)

        HStack(spacing: 5) {
            Button {
                showPopover.toggle()
            } label: {
                HStack(spacing: 5) {
                    Image(systemName: statusIconName)
                        .font(.system(size: 10.5, weight: .semibold))
                        .foregroundStyle(statusColor)

                    Text(verb)
                        .font(.system(size: theme.pointSize(.micro), weight: .medium))
                        .foregroundStyle(p.secondaryText)

                    Text(subject)
                        .font(.system(size: theme.pointSize(.micro), weight: .semibold, design: .monospaced))
                        .foregroundStyle(p.text)
                        .lineLimit(1)

                    if !meta.isEmpty {
                        Text("· \(meta)")
                            .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                            .foregroundStyle(p.tertiaryText)
                            .lineLimit(1)
                    }
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .help("Inspect package install receipt")

            Button {
                showPopover = false
                onDismiss(request.id)
            } label: {
                Image(systemName: "xmark")
                    .font(.system(size: 8.5, weight: .semibold))
                    .foregroundStyle(isDismissHovered ? p.text : p.tertiaryText)
                    .frame(width: 16, height: 16)
                    .background(
                        isDismissHovered ? p.border.opacity(0.65) : Color.clear,
                        in: Circle()
                    )
            }
            .buttonStyle(.plain)
            .onHover { isDismissHovered = $0 }
            .help("Dismiss receipt")
        }
        .padding(.leading, 8)
        .padding(.trailing, 5)
        .padding(.vertical, 4)
        .background(chipBackground, in: Capsule())
        .overlay(Capsule().stroke(chipBorderColor, lineWidth: showPopover ? 1.2 : 1))
        .popover(isPresented: $showPopover, arrowEdge: .bottom) {
            detailPopover
        }
    }

    private var statusIconName: String {
        switch request.state {
        case .installed: return "checkmark.circle.fill"
        case .failed: return "xmark.circle.fill"
        default: return "minus.circle.fill"
        }
    }

    private var statusColor: Color {
        switch request.state {
        case .installed: return theme.swiftUIColor("pill-done-fg", fallback: .green)
        case .failed: return theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        default: return theme.palette.tertiaryText
        }
    }

    private var chipBackground: Color {
        let p = theme.palette
        if showPopover {
            return p.accent.opacity(theme.mode == .dark ? 0.14 : 0.09)
        }
        if request.state == .failed {
            return theme.swiftUIColor("pill-blocked-bg", fallback: Color.red.opacity(0.10))
        }
        return theme.swiftUIColor("surface-sunken", fallback: p.surface)
    }

    private var chipBorderColor: Color {
        let p = theme.palette
        if showPopover { return p.accent.opacity(0.55) }
        if request.state == .failed {
            return theme.swiftUIColor("pill-blocked-fg", fallback: .red).opacity(0.45)
        }
        return p.border
    }

    @ViewBuilder
    private var stateBadge: some View {
        switch request.state {
        case .installed:
            if request.kind == .spacePackages {
                TonePill(label: "Saved", tone: "done")
            } else if request.decisionScope == "space" {
                TonePill(label: "Space toolchain", tone: "done")
            } else if request.decisionScope == "toolbox" || request.decisionScope == "auto" {
                TonePill(label: "Toolbox hit", tone: "done")
            } else {
                TonePill(label: "Installed", tone: "done")
            }
        case .denied:
            TonePill(label: "Denied", tone: "neutral")
        case .failed:
            TonePill(label: "Failed", tone: "blocked")
        default:
            TonePill(label: request.state.rawValue, tone: "neutral")
        }
    }

    private var detailPopover: some View {
        let p = theme.palette
        let isCap = request.kind == .capability
        let pkgProgress = Dictionary(uniqueKeysWithValues: (request.progress.packages ?? []).map { ($0.name, $0) })
        let scope = VMDepsDisplay.scopeBadge(request.decisionScope)
        let dur = VMDepsDisplay.formatDuration(ms: request.progress.durationMs)
        let cacheSummary = VMDepsDisplay.receiptCacheSummary(for: request)

        return VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                Label(
                    isCap ? "Capability Receipt" : "Package Receipt",
                    systemImage: isCap ? VMDepsDisplay.capabilityIcon(request.capability) : "shippingbox.fill"
                )
                .font(.system(size: theme.pointSize(.body), weight: .semibold))
                .foregroundStyle(p.text)
                Spacer(minLength: 8)
                stateBadge
            }

            Divider()

            if isCap {
                VStack(alignment: .leading, spacing: 4) {
                    Text(VMDepsDisplay.capabilityLabel(request.capability))
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                        .foregroundStyle(p.text)
                    Text(request.capability)
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .foregroundStyle(p.tertiaryText)
                }
            } else {
                FlowLayout(spacing: 6) {
                    ForEach(request.packages, id: \.self) { pkg in
                        let prog = pkgProgress[pkg]
                        HStack(spacing: 4) {
                            Image(systemName: prog?.status == "failed" ? "xmark.circle.fill" : statusIconName)
                                .font(.system(size: 9.5))
                                .foregroundStyle(prog?.status == "failed"
                                    ? theme.swiftUIColor("pill-blocked-fg", fallback: .red)
                                    : statusColor)
                            Text(pkg)
                                .font(.system(size: theme.pointSize(.mono), weight: .medium, design: .monospaced))
                                .foregroundStyle(p.text)
                            if let label = VMDepsDisplay.cacheStateLabel(prog?.cacheState) {
                                Text(label)
                                    .font(.system(size: 9, weight: .medium))
                                    .foregroundStyle(label == "cached"
                                        ? theme.swiftUIColor("pill-done-fg", fallback: .green)
                                        : p.tertiaryText)
                            }
                        }
                        .padding(.horizontal, 7)
                        .padding(.vertical, 3)
                        .background(p.surface, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border.opacity(0.8)))
                    }
                }
            }

            if !request.reason.isEmpty {
                Text(request.reason)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.secondaryText)
                    .fixedSize(horizontal: false, vertical: true)
            }

            let hasMetadata = !scope.isEmpty
                || !request.flakeRef.isEmpty
                || !request.repoKey.isEmpty
                || dur != nil
                || !(request.progress.message ?? "").isEmpty
            if hasMetadata {
                VStack(alignment: .leading, spacing: 5) {
                    if !scope.isEmpty {
                        metaRow(label: "Scope", value: scope, mono: false)
                    }
                    if !request.flakeRef.isEmpty {
                        metaRow(label: "Pin", value: "nixpkgs \(VMDepsDisplay.shortFlakeRev(request.flakeRef))", mono: true)
                    }
                    if !request.repoKey.isEmpty {
                        metaRow(label: "Repo", value: request.repoKey, mono: true)
                    }
                    if let dur {
                        let suffix = cacheSummary.map { " (\($0 == "cached" ? "cache hit" : "cache miss"))" } ?? ""
                        metaRow(label: "Duration", value: "\(dur)\(suffix)", mono: true)
                    }
                    if let msg = request.progress.message, !msg.isEmpty {
                        metaRow(label: "Result", value: msg, mono: false)
                    }
                }
                .padding(9)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border.opacity(0.7)))
            }

            if request.state == .failed, let err = request.progress.error, !err.isEmpty {
                Text(err)
                    .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
            }

            VStack(spacing: 6) {
                Button {
                    showPopover = false
                    onDismiss(request.id)
                } label: {
                    Text("Dismiss receipt from turn")
                        .font(.system(size: theme.pointSize(.small), weight: .medium))
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, 5)
                }
                .buttonStyle(.plain)
                .foregroundStyle(p.text)
                .background(p.surface, in: RoundedRectangle(cornerRadius: 7))
                .overlay(RoundedRectangle(cornerRadius: 7).stroke(p.border))

                Text("Still inspectable anytime in the microVM header pill.")
                    .font(.system(size: theme.pointSize(.micro)))
                    .foregroundStyle(p.tertiaryText)
            }
        }
        .padding(14)
        .frame(width: 300)
        .background(p.background)
    }

    @ViewBuilder
    private func metaRow(label: String, value: String, mono: Bool) -> some View {
        let p = theme.palette
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Text(label)
                .font(.system(size: theme.pointSize(.micro)))
                .foregroundStyle(p.tertiaryText)
            Spacer(minLength: 6)
            Text(value)
                .font(.system(size: theme.pointSize(.micro), design: mono ? .monospaced : .default))
                .foregroundStyle(p.text)
                .multilineTextAlignment(.trailing)
                .lineLimit(2)
        }
    }
}
