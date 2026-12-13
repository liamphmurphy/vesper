import AppKit
import SwiftUI
import VesperCore

/// Native `/desktops` (Fleet Deck) and `/desktops/:id` (Solo-First Full-Canvas
/// Desktop + On-Demand Co-Pilot Workbench) screen implementing approved Option 2 v2.
struct DesktopScreen: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    @State private var fleet = DesktopListDTO()
    @State private var loading = false
    @State private var errorMessage: String?
    @State private var filter = "all"
    @State private var showNewSheet = false
    @State private var showOverlaySheet = false
    @State private var actionPending = false
    @State private var viewMode: VmViewMode = .desktop
    @State private var terminalModel = DevTerminalModel()
    @State private var terminalReconnectSeq = 0
    @State private var connection = DesktopConnection()
    @State private var connectedDesktopId: String?
    @State private var popoutWindow: NSWindow?
    @State private var frameSentNotice = false

    private var selectedId: String? {
        context.match.params["id"]
    }

    private var selectedDesktop: DesktopVmDTO? {
        guard let id = selectedId else { return nil }
        return fleet.desktops.first(where: { $0.id == id })
    }

    var body: some View {
        Group {
            if let desktop = selectedDesktop {
                soloDesktopWorkspace(desktop)
            } else if selectedId != nil && loading {
                ProgressView("Loading desktop...")
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                fleetDeckView
            }
        }
        .background(theme.palette.background)
        .task(id: context.match.path) {
            await refreshFleet()
            if let desktop = selectedDesktop {
                viewMode = desktop.defaultMode == "terminal" && !desktop.desktopActive ? .terminal : .desktop
            }
            syncConnectionForSelection()
        }
        .onAppear {
            updateChromeAndSidebar()
        }
        .onChange(of: fleet) { _, _ in
            updateChromeAndSidebar()
            syncConnectionForSelection()
        }
        .onChange(of: selectedId) { _, _ in
            if let desktop = selectedDesktop {
                viewMode = desktop.defaultMode == "terminal" && !desktop.desktopActive ? .terminal : .desktop
            }
            updateChromeAndSidebar()
            syncConnectionForSelection()
        }
        .onChange(of: viewMode) { _, _ in
            syncConnectionForSelection()
        }
        .onDisappear {
            connection.close()
            terminalModel.socket.close()
            connectedDesktopId = nil
        }
        .sheet(isPresented: $showNewSheet) {
            NewDesktopSheet(capabilities: fleet.capabilities) { name, os, defaultMode, cpus, memMb, nixPackages, hostShares, autoStart in
                Task {
                    await createDesktop(
                        name: name,
                        os: os,
                        defaultMode: defaultMode,
                        cpus: cpus,
                        memMb: memMb,
                        nixPackages: nixPackages,
                        hostShares: hostShares,
                        autoStart: autoStart
                    )
                }
            }
        }
        .sheet(isPresented: $showOverlaySheet) {
            if let desktop = selectedDesktop {
                DevOverlaySheet(desktop: desktop) { pkgs, zshrc, tmuxConf in
                    Task { await syncDevOverlay(desktop.id, nixPackages: pkgs, zshrc: zshrc, tmuxConf: tmuxConf) }
                }
            }
        }
    }

    // MARK: - Solo-First Full-Canvas Workspace (/desktops/:id)

    private func soloDesktopWorkspace(_ desktop: DesktopVmDTO) -> some View {
        let p = theme.palette
        let isRunning = desktop.state == "running"
        let isInteractive = desktop.controlMode != "watch"

        return VStack(spacing: 0) {
            // Top Control Bar (Option 2 v2 + unified Desktop | Terminal switcher)
            HStack(spacing: 10) {
                VmModeSwitcherPill(
                    mode: viewMode,
                    desktopEnabled: true,
                    desktopHelp: desktop.desktopActive
                        ? "Live Wayland Metal canvas (PORT_DISPLAY)"
                        : "Lazily starts Wayland (labwc) on demand and mounts Metal canvas"
                ) { next in
                    viewMode = next
                    if next == .desktop && isRunning && !desktop.desktopActive {
                        Task { await ensureDesktopSession(desktop.id) }
                    }
                }

                Text(desktop.name)
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    .lineLimit(1)

                Text(transportSummary(desktop))
                    .font(.system(size: theme.pointSize(.small), design: .monospaced))
                    .foregroundStyle(p.tertiaryText)
                    .lineLimit(1)

                Spacer(minLength: 8)

                // Explicit 3-state control pill: You | Watch | Co-Pilot
                controlModePicker(desktop)

                if desktop.controlMode != "you" {
                    Button("Take Over") {
                        Task { await setControlMode(desktop.id, mode: "you") }
                    }
                    .foregroundStyle(.orange)
                    .help("Immediately snap control back to private solo mode (You)")
                }

                if isRunning && viewMode == .desktop {
                    Button {
                        connection.audioMuted.toggle()
                    } label: {
                        Image(systemName: connection.audioMuted ? "speaker.slash" : "speaker.wave.2")
                    }
                    .help(connection.audioMuted ? "Unmute guest PipeWire audio" : "Mute guest PipeWire audio")

                    Menu(connection.codecPreference.label) {
                        ForEach(DesktopConnection.CodecPreference.allCases, id: \.self) { pref in
                            Button(pref.label) {
                                connection.codecPreference = pref
                                connectedDesktopId = nil
                                syncConnectionForSelection()
                            }
                        }
                    }
                    .menuStyle(.borderlessButton)
                    .fixedSize()
                    .help("Adaptive frame codec (Auto uses Raw over local vsock and JPEG over Tailscale/WAN)")

                    Button(frameSentNotice ? "Frame Sent" : "Send Frame") {
                        Task { await sendFrameToChat(desktop) }
                    }
                    .disabled(actionPending || connection.state != .connected)
                    .help("Capture current desktop frame as PNG and attach it to artifacts/clipboard for Chat")
                }

                if isRunning {
                    Button("Dev Overlay") {
                        showOverlaySheet = true
                    }
                    .disabled(actionPending)
                    .help("Sync Nix packages, .zshrc, and tmux config into this VM")
                }

                Button("Checkpoint") {
                    Task { await createSnapshot(desktop) }
                }
                .disabled(actionPending)

                Button("+ Split Chat") {
                    context.openInNewTab("/chat")
                }

                Button("Pop Out ↗") {
                    openPopoutWindow(desktop)
                }
                .disabled(!isRunning || viewMode != .desktop)

                if isRunning {
                    Button("Stop") {
                        Task { await stopDesktop(desktop.id) }
                    }
                    .disabled(actionPending)
                } else {
                    Button("Start") {
                        Task { await startDesktop(desktop.id) }
                    }
                    .buttonStyle(.vesper(.primary))
                    .disabled(actionPending)
                }
            }
            .buttonStyle(.vesper())
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
            .background(p.surface)
            .overlay(alignment: .bottom) { Rectangle().fill(p.border).frame(height: 1) }

            if let err = desktop.error ?? connection.lastError ?? errorMessage, !err.isEmpty {
                HStack(spacing: 8) {
                    Image(systemName: "exclamationmark.triangle.fill")
                        .foregroundStyle(.orange)
                    Text(err)
                        .font(.system(size: theme.pointSize(.small)))
                        .lineLimit(4)
                        .textSelection(.enabled)
                    Spacer()
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 6)
                .background(Color.orange.opacity(0.12))
                .overlay(alignment: .bottom) { Rectangle().fill(p.border).frame(height: 1) }
            }

            // Live Unified Stage (Metal Desktop or SwiftTerm PTY)
            if isRunning {
                VmModeStageView(
                    mode: viewMode,
                    desktopId: desktop.id,
                    desktopConnection: connection,
                    terminalModel: terminalModel,
                    terminalReconnectSeq: terminalReconnectSeq,
                    interactive: isInteractive,
                    autoTakeOverOnInput: desktop.controlMode == "co_pilot",
                    client: context.store.client,
                    onTakeOver: {
                        Task { await setControlMode(desktop.id, mode: "you") }
                    },
                    onToggleFullscreen: {}
                )
            } else {
                VStack(spacing: 12) {
                    Image(systemName: osSymbol(desktop.os))
                        .font(.system(size: 36))
                        .foregroundStyle(p.secondaryText)
                    Text("\(desktop.name) is \(desktop.state)")
                        .font(.system(size: 15, weight: .semibold))
                    Text("\(desktop.os.uppercased()) · \(desktop.cpus) vCPU · \(memoryLabel(desktop.memoryMb)) RAM · \(desktop.transport)")
                        .font(.system(size: 12, design: .monospaced))
                        .foregroundStyle(p.secondaryText)
                    Button("Start Desktop") {
                        Task { await startDesktop(desktop.id) }
                    }
                    .buttonStyle(.vesper(.primary))
                    .disabled(actionPending)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(Color.black.opacity(0.25))
            }

            // Slim Bottom APFS Snapshot & Telemetry Footer
            HStack(spacing: 8) {
                Text("APFS:")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(p.secondaryText)
                if desktop.snapshots.isEmpty {
                    Text("No checkpoints yet")
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(p.tertiaryText)
                } else {
                    ForEach(desktop.snapshots.suffix(3)) { snap in
                        Button(snap.name) {
                            Task { await restoreSnapshot(desktop.id, snapshotId: snap.id) }
                        }
                        .buttonStyle(.plain)
                        .font(.system(size: 10.5, design: .monospaced))
                        .padding(.horizontal, 7)
                        .padding(.vertical, 2)
                        .background(p.surface, in: RoundedRectangle(cornerRadius: 4))
                        .overlay(RoundedRectangle(cornerRadius: 4).stroke(p.border, lineWidth: 1))
                        .help("Click to roll back overlay disk to snapshot \(snap.name)")
                    }
                }
                Spacer()
                Text(footerTelemetry(desktop))
                    .font(.system(size: 10.5, design: .monospaced))
                    .foregroundStyle(p.secondaryText)
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 7)
            .background(p.surface)
            .overlay(alignment: .top) { Rectangle().fill(p.border).frame(height: 1) }
        }
        .clipShape(RoundedRectangle(cornerRadius: 8))
        .overlay(
            RoundedRectangle(cornerRadius: 8)
                .stroke(desktop.controlMode == "co_pilot" ? Color.orange.opacity(0.65) : p.border, lineWidth: 1)
        )
        .padding(12)
    }

    private func controlModePicker(_ desktop: DesktopVmDTO) -> some View {
        let p = theme.palette
        let modes: [(id: String, label: String, color: Color)] = [
            ("you", "You", .green),
            ("watch", "Watch", p.accent),
            ("co_pilot", "Co-Pilot", .orange),
        ]
        return HStack(spacing: 2) {
            ForEach(modes, id: \.id) { mode in
                let active = desktop.controlMode == mode.id
                Button(mode.label) {
                    Task { await setControlMode(desktop.id, mode: mode.id) }
                }
                .buttonStyle(.plain)
                .font(.system(size: 11, weight: active ? .semibold : .regular))
                .foregroundStyle(active ? mode.color : p.secondaryText)
                .padding(.horizontal, 8)
                .padding(.vertical, 4)
                .background(
                    RoundedRectangle(cornerRadius: 5)
                        .fill(active ? mode.color.opacity(0.18) : Color.clear)
                )
            }
        }
        .padding(2)
        .background(p.background, in: RoundedRectangle(cornerRadius: 6))
        .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border, lineWidth: 1))
        .help("You: private solo control · Watch: read-only agent view · Co-Pilot: shared drive")
    }

    // MARK: - Fleet Deck Overview (/desktops)

    private var fleetDeckView: some View {
        let p = theme.palette
        let filtered = fleet.desktops.filter { vm in
            switch filter {
            case "running": return vm.state == "running"
            case "linux", "macos", "windows": return vm.os == filter
            default: return true
            }
        }

        return ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                HStack {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Desktops")
                            .font(.system(size: 20, weight: .bold))
                        Text("Solo-first native Linux microVMs with on-demand Co-Pilot and APFS checkpoints")
                            .font(.system(size: theme.pointSize(.small)))
                            .foregroundStyle(p.secondaryText)
                    }
                    Spacer()
                    Button("+ New Desktop") { showNewSheet = true }
                        .buttonStyle(.vesper(.primary))
                        .disabled(!fleet.capabilities.available)
                }

                // Capability & OS Readiness Strip
                HStack(spacing: 12) {
                    Circle()
                        .fill(fleet.capabilities.available ? Color.green : Color.orange)
                        .frame(width: 8, height: 8)
                    Text(fleet.capabilities.available ? "Local Runner Active" : "Runner Offline")
                        .font(.system(size: 12, weight: .semibold))
                    Text("·")
                        .foregroundStyle(p.tertiaryText)
                    Text("Supported: \(fleet.capabilities.supportedOs.joined(separator: ", ").uppercased())")
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(p.secondaryText)
                    if !fleet.capabilities.plannedOs.isEmpty {
                        Text("·")
                            .foregroundStyle(p.tertiaryText)
                        Text("Planned: \(fleet.capabilities.plannedOs.joined(separator: ", ").uppercased())")
                            .font(.system(size: 11, design: .monospaced))
                            .foregroundStyle(p.tertiaryText)
                    }
                    Spacer()
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 9)
                .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border, lineWidth: 1))

                if let note = fleet.capabilities.note, !note.isEmpty {
                    Text(note)
                        .font(.system(size: 12))
                        .foregroundStyle(p.secondaryText)
                        .padding(10)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(Color.orange.opacity(0.1), in: RoundedRectangle(cornerRadius: 8))
                        .overlay(RoundedRectangle(cornerRadius: 8).stroke(Color.orange.opacity(0.35), lineWidth: 1))
                }

                // Filter Chips
                HStack(spacing: 8) {
                    ForEach(["all", "running", "linux", "macos", "windows"], id: \.self) { chip in
                        let selected = filter == chip
                        Button(chip.capitalized) { filter = chip }
                            .buttonStyle(.plain)
                            .font(.system(size: 11.5, weight: selected ? .semibold : .regular))
                            .padding(.horizontal, 10)
                            .padding(.vertical, 4)
                            .background(selected ? p.accent.opacity(0.18) : p.surface, in: Capsule())
                            .overlay(Capsule().stroke(selected ? p.accent.opacity(0.55) : p.border, lineWidth: 1))
                            .foregroundStyle(selected ? p.accent : p.secondaryText)
                    }
                }

                // 2-Column Fleet Grid
                LazyVGrid(columns: [GridItem(.flexible(), spacing: 14), GridItem(.flexible(), spacing: 14)], spacing: 14) {
                    ForEach(filtered) { vm in
                        fleetCard(vm)
                    }
                    quickLaunchCard
                }

                Divider()
                    .padding(.vertical, 6)

                // Interactive ISO-installed VMs run in-process on this Mac.
                VirtualMachinesSection()
            }
            .padding(20)
        }
    }

    private func fleetCard(_ vm: DesktopVmDTO) -> some View {
        let p = theme.palette
        let isRunning = vm.state == "running"
        return VStack(alignment: .leading, spacing: 10) {
            HStack {
                Circle()
                    .fill(isRunning ? Color.green : Color.gray)
                    .frame(width: 8, height: 8)
                Text(vm.name)
                    .font(.system(size: 13.5, weight: .semibold))
                    .lineLimit(1)
                Spacer()
                Text(vm.controlMode == "you" ? "You" : vm.controlMode == "watch" ? "Watch" : "Co-Pilot")
                    .font(.system(size: 10, weight: .semibold, design: .monospaced))
                    .padding(.horizontal, 7)
                    .padding(.vertical, 2)
                    .background((vm.controlMode == "you" ? Color.green : Color.orange).opacity(0.16), in: Capsule())
                    .foregroundStyle(vm.controlMode == "you" ? Color.green : Color.orange)
            }

            Text("\(vm.os.uppercased()) · \(vm.transport) · \(vm.cpus) vCPU · \(memoryLabel(vm.memoryMb)) · \(vm.snapshots.count) snaps")
                .font(.system(size: 11, design: .monospaced))
                .foregroundStyle(p.secondaryText)

            HStack(spacing: 8) {
                Button(isRunning ? "Focus" : "Open") {
                    context.navigate("/desktops/\(vm.id)")
                }
                .buttonStyle(.vesper(.primary))

                if isRunning {
                    Button("Stop") { Task { await stopDesktop(vm.id) } }
                } else {
                    Button("Start") { Task { await startDesktop(vm.id) } }
                }
                Spacer()
                Button("Delete") { Task { await deleteDesktop(vm.id) } }
                    .foregroundStyle(.red)
            }
            .buttonStyle(.vesper())
        }
        .padding(14)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border, lineWidth: 1))
    }

    private var quickLaunchCard: some View {
        let p = theme.palette
        return VStack(alignment: .leading, spacing: 10) {
            Text("+ Quick Launch")
                .font(.system(size: 13, weight: .semibold))
                .foregroundStyle(p.secondaryText)
            Text("Spin up a clean Linux Wayland desktop (labwc + Chromium + foot) with instant APFS copy-on-write checkpoints.")
                .font(.system(size: 11.5))
                .foregroundStyle(p.tertiaryText)
            Button("New Linux Desktop") { showNewSheet = true }
                .buttonStyle(.vesper())
                .disabled(!fleet.capabilities.available)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(14)
        .background(p.surface.opacity(0.55), in: RoundedRectangle(cornerRadius: 10))
        .overlay(
            RoundedRectangle(cornerRadius: 10)
                .stroke(p.border, style: StrokeStyle(lineWidth: 1, dash: [5, 4]))
        )
    }

    // MARK: - Chrome, Sidebar & Pop-Out

    private func updateChromeAndSidebar() {
        context.chrome = NativeChrome(title: selectedDesktop?.name ?? "Desktops")
        context.sidebarView = AnyView(
            DesktopSidebarView(
                desktops: fleet.desktops,
                selectedId: selectedId,
                onSelect: { id in context.navigate("/desktops/\(id)") },
                onFleet: { context.navigate("/desktops") },
                onNew: { showNewSheet = true }
            )
        )
    }

    private func openPopoutWindow(_ desktop: DesktopVmDTO) {
        let view = DesktopCanvasView(
            connection: connection,
            interactive: desktop.controlMode != "watch",
            autoTakeOverOnInput: desktop.controlMode == "co_pilot",
            onTakeOver: { Task { await setControlMode(desktop.id, mode: "you") } }
        )
        let host = NSHostingController(rootView: view)
        let win = NSWindow(contentViewController: host)
        win.title = "\(desktop.name) — Vesper Desktop"
        win.setContentSize(NSSize(width: max(800, desktop.width / 2), height: max(540, desktop.height / 2)))
        win.center()
        win.makeKeyAndOrderFront(nil)
        popoutWindow = win
    }

    private func transportSummary(_ desktop: DesktopVmDTO) -> String {
        let scale = String(format: "%.0fx", Double(desktop.scaleX100) / 100.0)
        if let ms = connection.latencyMs {
            return "\(desktop.transport):2001 · \(ms)ms · \(scale) Retina"
        }
        return "\(desktop.transport):2001 · \(scale) Retina"
    }

    private func footerTelemetry(_ desktop: DesktopVmDTO) -> String {
        let mode = desktop.controlMode == "you" ? "Solo Control" : desktop.controlMode == "watch" ? "Agent Watching" : "Co-Pilot Active"
        let fpsPart = connection.fps > 0 ? "\(Int(connection.fps)) fps · " : ""
        return "\(fpsPart)\(desktop.cpus) vCPU · \(memoryLabel(desktop.memoryMb)) · \(mode) · Clipboard ON"
    }

    private func memoryLabel(_ mb: Int64) -> String {
        mb >= 1024 ? "\(mb / 1024) GB" : "\(mb) MB"
    }

    private func osSymbol(_ os: String) -> String {
        switch os {
        case "macos": return "laptopcomputer"
        case "windows": return "square.grid.2x2"
        default: return "desktopcomputer"
        }
    }

    // MARK: - Connection & API Actions

    private func syncConnectionForSelection() {
        guard let desktop = selectedDesktop,
              desktop.state == "running",
              viewMode == .desktop,
              desktop.desktopActive,
              let client = context.store.client else {
            if connectedDesktopId != nil {
                connection.close()
                connectedDesktopId = nil
            }
            return
        }
        if connectedDesktopId == desktop.id && connection.state != .disconnected { return }
        connectedDesktopId = desktop.id
        connection.connect(
            base: client.baseURL,
            desktopId: desktop.id,
            width: desktop.width,
            height: desktop.height,
            scaleX100: desktop.scaleX100,
            client: client
        )
    }

    private static func formatError(_ error: Error) -> String {
        (error as? APIError)?.userMessage ?? error.localizedDescription
    }

    private func ensureDesktopSession(_ id: String) async {
        guard let client = context.store.client else { return }
        actionPending = true
        defer { actionPending = false }
        do {
            _ = try await client.request("POST", "/api/v1/desktops/\(id)/desktop-session", timeout: 60)
            await refreshFleet()
            syncConnectionForSelection()
        } catch {
            errorMessage = Self.formatError(error)
            await refreshFleet(clearError: false)
        }
    }

    private func syncDevOverlay(_ id: String, nixPackages: [String], zshrc: String, tmuxConf: String) async {
        guard let client = context.store.client else { return }
        actionPending = true
        defer { actionPending = false }
        let payload: [String: Any] = [
            "nix_packages": nixPackages,
            "custom_zshrc": zshrc,
            "custom_tmux_conf": tmuxConf,
        ]
        do {
            let body = try JSONSerialization.data(withJSONObject: payload)
            _ = try await client.request("POST", "/api/v1/desktops/\(id)/dev-overlay", body: body, timeout: 120)
            await refreshFleet()
            terminalReconnectSeq += 1
        } catch {
            errorMessage = Self.formatError(error)
        }
    }

    private func refreshFleet(clearError: Bool = true) async {
        guard let client = context.store.client else { return }
        loading = true
        defer { loading = false }
        do {
            fleet = try await client.get("/api/v1/desktops", as: DesktopListDTO.self)
            if clearError {
                errorMessage = nil
            }
        } catch {
            errorMessage = Self.formatError(error)
        }
    }

    private func createDesktop(
        name: String,
        os: String,
        defaultMode: String,
        cpus: Int,
        memMb: Int64,
        nixPackages: [String],
        hostShares: [String],
        autoStart: Bool
    ) async {
        guard let client = context.store.client else { return }
        actionPending = true
        defer { actionPending = false }
        let payload: [String: Any] = [
            "name": name,
            "os": os,
            "default_mode": defaultMode,
            "cpus": cpus,
            "memory_mb": memMb,
            "nix_packages": nixPackages,
            "host_shares": hostShares,
            "auto_start": autoStart,
        ]
        do {
            let body = try JSONSerialization.data(withJSONObject: payload)
            let data = try await client.request("POST", "/api/v1/desktops", body: body, timeout: 60)
            let created = try JSONDecoder().decode(DesktopVmDTO.self, from: data)
            await refreshFleet()
            context.navigate("/desktops/\(created.id)")
        } catch {
            errorMessage = Self.formatError(error)
            await refreshFleet(clearError: false)
        }
    }

    private func startDesktop(_ id: String) async {
        guard let client = context.store.client else { return }
        actionPending = true
        defer { actionPending = false }
        do {
            _ = try await client.request("POST", "/api/v1/desktops/\(id)/start", timeout: 60)
            await refreshFleet()
            syncConnectionForSelection()
        } catch {
            errorMessage = Self.formatError(error)
            await refreshFleet(clearError: false)
        }
    }

    private func stopDesktop(_ id: String) async {
        guard let client = context.store.client else { return }
        actionPending = true
        defer { actionPending = false }
        connection.close()
        connectedDesktopId = nil
        do {
            _ = try await client.request("POST", "/api/v1/desktops/\(id)/stop")
            await refreshFleet()
        } catch {
            errorMessage = Self.formatError(error)
        }
    }

    private func deleteDesktop(_ id: String) async {
        guard let client = context.store.client else { return }
        actionPending = true
        defer { actionPending = false }
        if connectedDesktopId == id {
            connection.close()
            connectedDesktopId = nil
        }
        do {
            _ = try await client.request("DELETE", "/api/v1/desktops/\(id)")
            await refreshFleet()
            if selectedId == id { context.navigate("/desktops") }
        } catch {
            errorMessage = Self.formatError(error)
        }
    }

    private func setControlMode(_ id: String, mode: String) async {
        guard let client = context.store.client else { return }
        do {
            let body = try JSONSerialization.data(withJSONObject: ["control_mode": mode])
            _ = try await client.request("PATCH", "/api/v1/desktops/\(id)/control", body: body)
            await refreshFleet()
        } catch {
            errorMessage = Self.formatError(error)
        }
    }

    private func sendFrameToChat(_ desktop: DesktopVmDTO) async {
        guard let client = context.store.client else { return }
        actionPending = true
        defer { actionPending = false }
        var payload: [String: Any] = [
            "caption": "Frame from \(desktop.name)",
        ]
        if let chatId = desktop.chatId, !chatId.isEmpty {
            payload["chat_id"] = chatId
        }
        if let png = connection.capturePngData() {
            payload["png_base64"] = png.base64EncodedString()
            if let img = NSImage(data: png) {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.writeObjects([img])
            }
        }
        do {
            let body = try JSONSerialization.data(withJSONObject: payload)
            _ = try await client.request("POST", "/api/v1/desktops/\(desktop.id)/send-frame", body: body)
            frameSentNotice = true
            Task { @MainActor in
                try? await Task.sleep(for: .seconds(2))
                frameSentNotice = false
            }
        } catch {
            errorMessage = Self.formatError(error)
        }
    }

    private func createSnapshot(_ desktop: DesktopVmDTO) async {
        guard let client = context.store.client else { return }
        actionPending = true
        defer { actionPending = false }
        do {
            let body = try JSONSerialization.data(withJSONObject: ["name": "checkpoint-\(desktop.snapshots.count + 1)"])
            _ = try await client.request("POST", "/api/v1/desktops/\(desktop.id)/snapshots", body: body)
            await refreshFleet()
        } catch {
            errorMessage = Self.formatError(error)
        }
    }

    private func restoreSnapshot(_ id: String, snapshotId: String) async {
        guard let client = context.store.client else { return }
        actionPending = true
        defer { actionPending = false }
        if connectedDesktopId == id {
            connection.close()
            connectedDesktopId = nil
        }
        do {
            _ = try await client.request("POST", "/api/v1/desktops/\(id)/snapshots/\(snapshotId)/restore", timeout: 60)
            await refreshFleet()
            syncConnectionForSelection()
        } catch {
            errorMessage = Self.formatError(error)
            await refreshFleet(clearError: false)
        }
    }
}

private struct DesktopSidebarView: View {
    @Environment(\.vesperTheme) private var theme
    let desktops: [DesktopVmDTO]
    let selectedId: String?
    let onSelect: (String) -> Void
    let onFleet: () -> Void
    let onNew: () -> Void

    var body: some View {
        let p = theme.palette
        let running = desktops.filter { $0.state == "running" }
        let stopped = desktops.filter { $0.state != "running" }

        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text("Desktops")
                    .font(.system(size: 13.5, weight: .semibold))
                Spacer()
                Button("Fleet", action: onFleet)
                    .buttonStyle(.vesper())
                Button("+ VM", action: onNew)
                    .buttonStyle(.vesper(.primary))
            }
            .padding(.horizontal, 12)
            .padding(.top, 8)

            ScrollView {
                VStack(alignment: .leading, spacing: 6) {
                    if !running.isEmpty {
                        sectionHeader("RUNNING (\(running.count))")
                        ForEach(running) { vm in row(vm) }
                    }
                    if !stopped.isEmpty {
                        sectionHeader("STOPPED (\(stopped.count))")
                        ForEach(stopped) { vm in row(vm) }
                    }
                    if desktops.isEmpty {
                        Text("No desktops yet. Click + VM to launch a Linux desktop.")
                            .font(.system(size: 11.5))
                            .foregroundStyle(p.tertiaryText)
                            .padding(.horizontal, 12)
                            .padding(.top, 8)
                    }
                }
                .padding(.vertical, 4)
            }
        }
    }

    private func sectionHeader(_ text: String) -> some View {
        Text(text)
            .font(.system(size: 10, weight: .semibold))
            .foregroundStyle(theme.palette.tertiaryText)
            .padding(.horizontal, 12)
            .padding(.top, 6)
    }

    private func row(_ vm: DesktopVmDTO) -> some View {
        let p = theme.palette
        let active = selectedId == vm.id
        return Button { onSelect(vm.id) } label: {
            HStack(spacing: 8) {
                Circle()
                    .fill(vm.state == "running" ? Color.green : Color.gray)
                    .frame(width: 7, height: 7)
                VStack(alignment: .leading, spacing: 1) {
                    Text(vm.name)
                        .font(.system(size: 12, weight: active ? .semibold : .regular))
                        .foregroundStyle(p.text)
                        .lineLimit(1)
                    Text("\(vm.os) · \(vm.controlMode == "you" ? "Solo" : vm.controlMode)")
                        .font(.system(size: 10, design: .monospaced))
                        .foregroundStyle(p.secondaryText)
                }
                Spacer()
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            .background(active ? p.selected : Color.clear, in: RoundedRectangle(cornerRadius: 6))
        }
        .buttonStyle(.plain)
        .padding(.horizontal, 8)
    }
}

private struct NewDesktopSheet: View {
    @Environment(\.dismiss) private var dismiss
    let capabilities: DesktopCapabilitiesDTO
    let onCreate: (String, String, String, Int, Int64, [String], [String], Bool) -> Void

    @State private var name = "ubuntu-dev-gui"
    @State private var os = "linux"
    @State private var defaultMode = "desktop"
    @State private var cpus = 4
    @State private var memoryGb = 4
    @State private var nixPackagesRaw = ""
    @State private var hostSharesRaw = ""
    @State private var autoStart = true

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("New Desktop / Workspace VM")
                .font(.system(size: 16, weight: .semibold))

            TextField("Name", text: $name)
                .textFieldStyle(.roundedBorder)

            Picker("Guest OS", selection: $os) {
                Text("Linux (Wayland · labwc + Nix PTY)").tag("linux")
                Text("macOS (Planned · PR 4)").tag("macos")
                Text("Windows 11 ARM64 (Planned · PR 5)").tag("windows")
            }

            Picker("Default Mode", selection: $defaultMode) {
                Text("Desktop (Wayland + Terminal)").tag("desktop")
                Text("Terminal-Only (Headless · Lazy GUI)").tag("terminal")
            }

            HStack {
                Stepper("vCPUs: \(cpus)", value: $cpus, in: 1...12)
                Spacer()
                Stepper("RAM: \(memoryGb) GB", value: $memoryGb, in: 2...16, step: 2)
            }

            TextField("Nix packages (comma-separated, optional)", text: $nixPackagesRaw)
                .textFieldStyle(.roundedBorder)

            TextField("Host VirtIOFS folders (comma-separated abs paths, optional)", text: $hostSharesRaw)
                .textFieldStyle(.roundedBorder)

            Toggle("Start immediately (Solo mode)", isOn: $autoStart)

            if os == "linux" && !capabilities.hasDesktopImage {
                Text("desktop-base.erofs not found yet — uncheck Start immediately or run deploy/microvm/build-images.sh --desktop-rootfs.")
                    .font(.system(size: 11))
                    .foregroundStyle(.orange)
            }

            HStack {
                Spacer()
                Button("Cancel") { dismiss() }
                Button("Create") {
                    let pkgs = nixPackagesRaw
                        .split(separator: ",")
                        .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
                        .filter { !$0.isEmpty }
                    let shares = hostSharesRaw
                        .split(separator: ",")
                        .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
                        .filter { !$0.isEmpty }
                    onCreate(name, os, defaultMode, cpus, Int64(memoryGb) * 1024, pkgs, shares, autoStart)
                    dismiss()
                }
                .buttonStyle(.borderedProminent)
                .disabled(os != "linux")
            }
        }
        .padding(20)
        .frame(width: 440)
    }
}

private struct DevOverlaySheet: View {
    @Environment(\.dismiss) private var dismiss
    let desktop: DesktopVmDTO
    let onSync: ([String], String, String) -> Void

    @State private var nixPackagesRaw: String
    @State private var customZshrc = ""
    @State private var customTmuxConf = ""

    init(desktop: DesktopVmDTO, onSync: @escaping ([String], String, String) -> Void) {
        self.desktop = desktop
        self.onSync = onSync
        _nixPackagesRaw = State(initialValue: desktop.nixPackages.joined(separator: ", "))
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Sync Dev Overlay — \(desktop.name)")
                .font(.system(size: 15, weight: .semibold))
            Text("Install Nix packages into the shared profile and sync dotfiles inside this VM.")
                .font(.system(size: 12))
                .foregroundStyle(.secondary)
            TextField("Nix packages (e.g. ripgrep, neovim, fd)", text: $nixPackagesRaw)
                .textFieldStyle(.roundedBorder)
            TextField("Custom ~/.zshrc snippet (optional)", text: $customZshrc)
                .textFieldStyle(.roundedBorder)
            TextField("Custom ~/.tmux.conf snippet (optional)", text: $customTmuxConf)
                .textFieldStyle(.roundedBorder)
            HStack {
                Spacer()
                Button("Cancel") { dismiss() }
                Button("Sync Overlay") {
                    let pkgs = nixPackagesRaw
                        .split(separator: ",")
                        .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
                        .filter { !$0.isEmpty }
                    onSync(pkgs, customZshrc, customTmuxConf)
                    dismiss()
                }
                .buttonStyle(.borderedProminent)
            }
        }
        .padding(20)
        .frame(width: 420)
    }
}
