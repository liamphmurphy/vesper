import AppKit
import SwiftUI
import VesperCore

/// "Virtual Machines" section of the Desktops screen: interactive VMs
/// installed from an ISO and run in a native console on this Mac.
struct VirtualMachinesSection: View {
    @Environment(\.vesperTheme) private var theme
    private let library = VirtualMachineLibrary.shared

    @State private var showNew = false
    @State private var editing: VirtualMachineLibrary.Entry?
    @State private var confirmDelete: VirtualMachineLibrary.Entry?
    @State private var errorMessage: String?

    var body: some View {
        let p = theme.palette
        VStack(alignment: .leading, spacing: 12) {
            HStack(alignment: .firstTextBaseline) {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Virtual Machines")
                        .font(.system(size: 16, weight: .bold))
                    Text("Install any ARM64 OS from an ISO and use it in a full console: cursor capture, Retina scaling, clipboard, shared folders and snapshots.")
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.secondaryText)
                }
                Spacer()
                Button("+ New VM") { showNew = true }
                    .buttonStyle(.vesper(.primary))
                    .disabled(!VirtualMachineLibrary.isSupported)
            }

            if !VirtualMachineLibrary.isSupported {
                notice("This Mac can't run virtual machines (Virtualization.framework reports no support).")
            }
            if let errorMessage {
                notice(errorMessage)
            }
            ForEach(library.loadErrors.sorted(by: { $0.key < $1.key }), id: \.key) { name, reason in
                notice("Couldn't read \(name): \(reason)")
            }

            LazyVGrid(columns: [GridItem(.flexible(), spacing: 14), GridItem(.flexible(), spacing: 14)], spacing: 14) {
                ForEach(library.entries) { entry in
                    VirtualMachineCard(
                        entry: entry,
                        session: library.existingSession(for: entry.id),
                        diskUsage: library.diskUsageBytes(entry),
                        onOpen: { open(entry) },
                        onStart: { start(entry) },
                        onSettings: { editing = entry },
                        onDelete: { confirmDelete = entry }
                    )
                }
                if library.entries.isEmpty && library.loaded {
                    emptyCard
                }
            }
        }
        .onAppear { if !library.loaded { library.reload() } }
        .sheet(isPresented: $showNew) {
            VirtualMachineSettingsSheet(mode: .create) { draft in
                do {
                    let entry = try library.create(draft)
                    errorMessage = nil
                    open(entry, start: true)
                    return nil
                } catch {
                    return error.localizedDescription
                }
            }
        }
        .sheet(item: $editing) { entry in
            VirtualMachineSettingsSheet(
                mode: .edit(entry.config, running: library.existingSession(for: entry.id)?.machine != nil)
            ) { updated in
                library.save(updated)
                return nil
            }
        }
        .confirmationDialog(
            "Delete \"\(confirmDelete?.config.name ?? "")\"?",
            isPresented: Binding(get: { confirmDelete != nil }, set: { if !$0 { confirmDelete = nil } })
        ) {
            Button("Move to Trash", role: .destructive) {
                if let entry = confirmDelete {
                    Task {
                        do { try await library.delete(entry.id) } catch { errorMessage = error.localizedDescription }
                    }
                }
                confirmDelete = nil
            }
        } message: {
            Text("The VM is powered off and its bundle (disk, snapshots) moves to the Trash.")
        }
    }

    private var emptyCard: some View {
        let p = theme.palette
        return VStack(alignment: .leading, spacing: 8) {
            Text("No virtual machines yet")
                .font(.system(size: 13, weight: .semibold))
                .foregroundStyle(p.secondaryText)
            Text("Download an ARM64 installer (Ubuntu, Fedora, Debian, Windows 11 on ARM…), then create a VM from it.")
                .font(.system(size: 11.5))
                .foregroundStyle(p.tertiaryText)
            Button("Create from ISO…") { showNew = true }
                .buttonStyle(.vesper())
                .disabled(!VirtualMachineLibrary.isSupported)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(14)
        .background(p.surface.opacity(0.55), in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border, style: StrokeStyle(lineWidth: 1, dash: [5, 4])))
    }

    private func notice(_ text: String) -> some View {
        Text(text)
            .font(.system(size: 12))
            .foregroundStyle(theme.palette.secondaryText)
            .padding(10)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Color.orange.opacity(0.1), in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).stroke(Color.orange.opacity(0.35), lineWidth: 1))
    }

    private func open(_ entry: VirtualMachineLibrary.Entry, start: Bool = false) {
        guard let session = library.session(for: entry.id) else { return }
        VirtualMachineConsoleWindows.shared.open(session, library: library)
        if start, session.machine == nil { Task { await session.start() } }
    }

    private func start(_ entry: VirtualMachineLibrary.Entry) {
        open(entry, start: true)
    }
}

private struct VirtualMachineCard: View {
    @Environment(\.vesperTheme) private var theme
    let entry: VirtualMachineLibrary.Entry
    let session: VirtualMachineSession?
    let diskUsage: UInt64
    let onOpen: () -> Void
    let onStart: () -> Void
    let onSettings: () -> Void
    let onDelete: () -> Void

    var body: some View {
        let p = theme.palette
        let cfg = entry.config
        let phase = session?.phase ?? .stopped
        let live = session?.machine != nil
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Circle()
                    .fill(live ? (phase == .paused ? Color.yellow : Color.green) : Color.gray)
                    .frame(width: 8, height: 8)
                Text(cfg.name)
                    .font(.system(size: 13.5, weight: .semibold))
                    .lineLimit(1)
                Spacer()
                Text(osLabel(cfg.guestOs))
                    .font(.system(size: 10, weight: .semibold, design: .monospaced))
                    .padding(.horizontal, 7)
                    .padding(.vertical, 2)
                    .background(p.accent.opacity(0.14), in: Capsule())
                    .foregroundStyle(p.accent)
            }
            Text("\(cfg.cpuCount) CPU · \(formatMemory(cfg.memoryMib)) · \(cfg.diskGib) GB (\(ByteCountFormatter.string(fromByteCount: Int64(diskUsage), countStyle: .file)) used) · \(cfg.snapshots.count) snaps")
                .font(.system(size: 11, design: .monospaced))
                .foregroundStyle(p.secondaryText)
            HStack(spacing: 6) {
                Text(statusLine(cfg, phase: phase, live: live))
                    .font(.system(size: 11))
                    .foregroundStyle(p.tertiaryText)
                    .lineLimit(1)
                if let ip = session?.guestIP {
                    Text("· \(ip)")
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(p.tertiaryText)
                        .textSelection(.enabled)
                }
            }
            HStack(spacing: 8) {
                Button(live ? "Show Console" : "Open") { onOpen() }
                    .buttonStyle(.vesper(.primary))
                if !live {
                    Button(session?.isSuspended == true ? "Resume" : "Start") { onStart() }
                } else {
                    Button("Shut Down") { session?.requestShutdown() }
                }
                Button("Settings") { onSettings() }
                Spacer()
                Button("Delete") { onDelete() }
                    .foregroundStyle(.red)
            }
            .buttonStyle(.vesper())
        }
        .padding(14)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border, lineWidth: 1))
    }

    private func osLabel(_ os: IvGuestOs) -> String {
        switch os {
        case .linux: "LINUX"
        case .windows: "WINDOWS"
        case .other: "OTHER"
        }
    }

    private func statusLine(_ cfg: IvMachineConfig, phase: VirtualMachineSession.Phase, live: Bool) -> String {
        if case .failed(let message) = phase { return "Failed: \(message)" }
        if live { return phase.label }
        if session?.isSuspended == true { return "Suspended" }
        if cfg.installerAttached, let iso = cfg.installerPath {
            return "Installer: \((iso as NSString).lastPathComponent)"
        }
        return "Stopped"
    }
}
