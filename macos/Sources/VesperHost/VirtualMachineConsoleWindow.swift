import AppKit
import SwiftUI
import UniformTypeIdentifiers
import Virtualization
import VesperCore

/// One console window per interactive VM. Closing the window leaves the VM
/// running; reopening it reattaches the display.
@MainActor
final class VirtualMachineConsoleWindows {
    static let shared = VirtualMachineConsoleWindows()
    private var controllers: [String: VirtualMachineConsoleWindowController] = [:]

    func open(_ session: VirtualMachineSession, library: VirtualMachineLibrary) {
        let id = session.config.id
        if let existing = controllers[id] {
            existing.showWindow(nil)
            existing.window?.makeKeyAndOrderFront(nil)
            return
        }
        let controller = VirtualMachineConsoleWindowController(session: session, library: library)
        controller.onClose = { [weak self] in self?.controllers[id] = nil }
        controllers[id] = controller
        controller.showWindow(nil)
        controller.window?.makeKeyAndOrderFront(nil)
    }

    func close(id: String) {
        controllers[id]?.close()
        controllers[id] = nil
    }
}

/// Owns the console's `CapturingVirtualMachineView` and keeps it in step with
/// the session: attaches the running machine, applies input settings, and
/// drives guest display resizes from the window geometry.
@MainActor
@Observable
final class VirtualMachineConsoleModel {
    let session: VirtualMachineSession
    let library: VirtualMachineLibrary
    @ObservationIgnored let view: CapturingVirtualMachineView
    private(set) var captured = false
    /// Briefly shows the release hint after capturing.
    private(set) var showCaptureHint = false
    @ObservationIgnored private var resizeTask: Task<Void, Never>?
    @ObservationIgnored private var hintTask: Task<Void, Never>?

    init(session: VirtualMachineSession, library: VirtualMachineLibrary) {
        self.session = session
        self.library = library
        view = CapturingVirtualMachineView()
        view.automaticallyReconfiguresDisplay = false
        view.onCaptureChange = { [weak self] captured in self?.captureChanged(captured) }
        view.onGeometryChange = { [weak self] in self?.scheduleDisplayResize() }
        sync()
    }

    var releaseLabel: String { ivReleaseShortcutLabel(shortcut: session.config.releaseShortcut) }

    /// Re-applies the machine and input settings to the view.
    func sync() {
        let cfg = session.config
        if view.virtualMachine !== session.machine {
            view.release()
            view.virtualMachine = session.machine
            scheduleDisplayResize(immediately: true)
        }
        view.releaseShortcut = cfg.releaseShortcut
        view.captureOnClick = cfg.captureOnClick
        view.capturesSystemKeysWhenCaptured = cfg.captureSystemKeys
        if session.machine == nil { view.release() }
    }

    func toggleCapture() {
        if view.isCaptured { view.release() } else { view.capture() }
    }

    func setScaling(_ scaling: IvDisplayScaling) {
        var cfg = session.config
        guard cfg.displayScaling != scaling else { return }
        cfg.displayScaling = scaling
        library.save(cfg)
        scheduleDisplayResize(immediately: true)
    }

    private func captureChanged(_ value: Bool) {
        captured = value
        hintTask?.cancel()
        showCaptureHint = value
        guard value else { return }
        hintTask = Task { [weak self] in
            try? await Task.sleep(for: .seconds(3))
            guard !Task.isCancelled else { return }
            self?.showCaptureHint = false
        }
    }

    /// Debounced so a live window drag sends one mode change when it settles.
    func scheduleDisplayResize(immediately: Bool = false) {
        resizeTask?.cancel()
        resizeTask = Task { [weak self] in
            if !immediately { try? await Task.sleep(for: .milliseconds(350)) }
            guard !Task.isCancelled, let self else { return }
            let cfg = self.session.config
            guard cfg.autoResizeDisplay else { return }
            let size = self.view.bounds.size
            let scale = self.view.window?.backingScaleFactor ?? NSScreen.main?.backingScaleFactor ?? 2
            guard size.width > 0, size.height > 0 else { return }
            let target = ivDisplaySize(
                viewWidthPt: Double(size.width),
                viewHeightPt: Double(size.height),
                backingScale: Double(scale),
                scaling: cfg.displayScaling
            )
            self.session.reconfigureDisplay(target)
        }
    }
}

final class VirtualMachineConsoleWindowController: NSWindowController, NSWindowDelegate {
    let model: VirtualMachineConsoleModel
    var onClose: (() -> Void)?

    init(session: VirtualMachineSession, library: VirtualMachineLibrary) {
        model = VirtualMachineConsoleModel(session: session, library: library)
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 1280, height: 840),
            styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
            backing: .buffered,
            defer: false
        )
        window.title = session.config.name
        window.titlebarAppearsTransparent = false
        window.collectionBehavior.insert(.fullScreenPrimary)
        window.minSize = NSSize(width: 720, height: 520)
        window.isReleasedWhenClosed = false
        window.setFrameAutosaveName("vesper.vm.console.\(session.config.id)")
        if !window.setFrameUsingName("vesper.vm.console.\(session.config.id)") { window.center() }
        super.init(window: window)
        window.delegate = self
        window.contentView = NSHostingView(rootView: VirtualMachineConsoleContent(model: model))
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    func windowWillClose(_ notification: Notification) {
        model.view.release()
        onClose?()
        onClose = nil
    }
}

// MARK: - SwiftUI chrome

private struct VirtualMachineConsoleContent: View {
    @Bindable var model: VirtualMachineConsoleModel
    @State private var snapshotError: String?
    @State private var confirmRestore: IvSnapshot?

    private var session: VirtualMachineSession { model.session }

    var body: some View {
        VStack(spacing: 0) {
            toolbar
            Divider()
            ZStack {
                Color.black
                ConsoleViewHost(view: model.view)
                    .opacity(session.machine == nil ? 0 : 1)
                if session.machine == nil { stoppedOverlay }
                if model.showCaptureHint {
                    Text("Cursor captured. Press \(model.releaseLabel) to release it.")
                        .font(.system(size: 13, weight: .medium))
                        .padding(.horizontal, 14)
                        .padding(.vertical, 8)
                        .background(.black.opacity(0.75), in: Capsule())
                        .foregroundStyle(.white)
                        .transition(.opacity)
                        .allowsHitTesting(false)
                        .frame(maxHeight: .infinity, alignment: .top)
                        .padding(.top, 16)
                }
            }
            .animation(.easeInOut(duration: 0.2), value: model.showCaptureHint)
            Divider()
            statusBar
        }
        .frame(minWidth: 720, minHeight: 520)
        .onChange(of: session.machine) { _, _ in model.sync() }
        .onChange(of: session.config) { _, _ in model.sync() }
        .alert("Snapshot", isPresented: Binding(get: { snapshotError != nil }, set: { if !$0 { snapshotError = nil } })) {
            Button("OK") { snapshotError = nil }
        } message: {
            Text(snapshotError ?? "")
        }
        .confirmationDialog(
            "Restore \"\(confirmRestore?.name ?? "")\"?",
            isPresented: Binding(get: { confirmRestore != nil }, set: { if !$0 { confirmRestore = nil } })
        ) {
            Button("Restore", role: .destructive) {
                if let snap = confirmRestore { restore(snap) }
                confirmRestore = nil
            }
        } message: {
            Text(session.machine == nil
                 ? "The disk goes back to this snapshot. Changes since then are lost."
                 : "The VM will be powered off first. Changes since the snapshot are lost.")
        }
    }

    private var toolbar: some View {
        HStack(spacing: 8) {
            Circle()
                .fill(phaseColor)
                .frame(width: 8, height: 8)
            Text(session.phase.label)
                .font(.system(size: 12, weight: .medium))
                .foregroundStyle(.secondary)

            Divider().frame(height: 16)

            switch session.phase {
            case .stopped, .failed:
                Button { Task { await session.start() } } label: { Label("Start", systemImage: "play.fill") }
            case .running:
                Button { Task { await session.pause() } } label: { Label("Pause", systemImage: "pause.fill") }
                Button { session.requestShutdown() } label: { Label("Shut Down", systemImage: "power") }
            case .paused:
                Button { Task { await session.resume() } } label: { Label("Resume", systemImage: "play.fill") }
            default:
                ProgressView().controlSize(.small)
            }

            Menu {
                Button("Restart") { Task { await session.restart() } }
                    .disabled(session.machine == nil)
                Button("Suspend") {
                    Task {
                        do { try await session.suspend() } catch { snapshotError = "Couldn't suspend: \(error.localizedDescription)" }
                    }
                }
                .disabled(session.machine == nil || !session.canSaveState)
                Divider()
                Button("Force Stop", role: .destructive) { Task { await session.forceStop() } }
                    .disabled(session.machine == nil)
            } label: {
                Image(systemName: "ellipsis.circle")
            }
            .menuIndicator(.hidden)
            .fixedSize()

            Divider().frame(height: 16)

            installerMenu
            snapshotMenu

            Spacer()

            Picker("Scaling", selection: Binding(get: { session.config.displayScaling }, set: { model.setScaling($0) })) {
                Text("Retina").tag(IvDisplayScaling.retina)
                Text("Standard").tag(IvDisplayScaling.standard)
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .frame(width: 150)
            .help("Retina: sharp, one guest pixel per screen pixel. Standard: larger UI, one guest pixel per point.")
            .disabled(!session.config.autoResizeDisplay)

            Button {
                model.toggleCapture()
            } label: {
                Label(model.captured ? "Release (\(model.releaseLabel))" : "Capture", systemImage: model.captured ? "cursorarrow.rays" : "cursorarrow")
            }
            .disabled(session.machine == nil)
            .help("Capture the cursor and keyboard. Press \(model.releaseLabel) to release.")

            Button {
                model.view.window?.toggleFullScreen(nil)
            } label: {
                Image(systemName: "arrow.up.left.and.arrow.down.right")
            }
            .help("Full screen")
        }
        .buttonStyle(.borderless)
        .labelStyle(.titleAndIcon)
        .font(.system(size: 12))
        .padding(.horizontal, 12)
        .padding(.vertical, 7)
        .padding(.top, 22) // full-size content view: clear the title bar
        .background(.bar)
    }

    private var installerMenu: some View {
        Menu {
            if session.installerInserted {
                Button("Eject Installer") { Task { await session.ejectInstaller() } }
            } else if session.config.installerPath != nil {
                Button("Insert \(installerName)") { Task { await session.insertInstaller() } }
            }
            Button("Choose Installer Image…") {
                if let path = chooseInstallerImage() { Task { await session.insertInstaller(path: path) } }
            }
        } label: {
            Label(session.installerInserted ? installerName : "No installer", systemImage: "opticaldisc")
        }
        .fixedSize()
        .help(session.installerInserted ? "Installer attached as a USB drive" : "Attach an ISO as a USB drive")
    }

    private var snapshotMenu: some View {
        Menu {
            Button("Take Snapshot") {
                Task {
                    do { _ = try await session.takeSnapshot(name: nil) } catch { snapshotError = error.localizedDescription }
                }
            }
            .disabled(session.phase == .saving || session.phase == .restoring || session.phase == .starting)
            if !session.config.snapshots.isEmpty {
                Divider()
                ForEach(session.config.snapshots.reversed(), id: \.id) { snap in
                    Menu("\(snap.name)\(snap.live ? " (live)" : "")") {
                        Button("Restore…") { confirmRestore = snap }
                        Button("Delete", role: .destructive) {
                            do { try session.deleteSnapshot(snap) } catch { snapshotError = error.localizedDescription }
                        }
                    }
                }
            }
        } label: {
            Label("Snapshots", systemImage: "clock.arrow.circlepath")
        }
        .fixedSize()
    }

    private var stoppedOverlay: some View {
        VStack(spacing: 12) {
            Text(session.config.name)
                .font(.system(size: 22, weight: .semibold))
                .foregroundStyle(.white)
            if case .failed(let message) = session.phase {
                Text(message)
                    .font(.system(size: 12))
                    .foregroundStyle(.orange)
                    .multilineTextAlignment(.center)
                    .frame(maxWidth: 520)
            } else if session.isSuspended {
                Text("Suspended. Starting resumes where it left off.")
                    .font(.system(size: 12))
                    .foregroundStyle(.white.opacity(0.7))
            }
            if session.phase == .stopped || isFailed {
                Button { Task { await session.start() } } label: {
                    Label(session.isSuspended ? "Resume" : "Start", systemImage: "play.fill")
                        .padding(.horizontal, 10)
                }
                .controlSize(.large)
                .buttonStyle(.borderedProminent)
            } else {
                ProgressView().controlSize(.regular).tint(.white)
            }
            if session.config.installerAttached, session.config.installerPath != nil {
                Text("Boots from \(installerName) when the disk has no OS yet.")
                    .font(.system(size: 11))
                    .foregroundStyle(.white.opacity(0.55))
            }
        }
        .padding(24)
    }

    private var statusBar: some View {
        HStack(spacing: 14) {
            Text("\(session.config.cpuCount) CPU · \(formatMemory(session.config.memoryMib)) · \(session.config.diskGib) GB disk")
            if session.config.networkEnabled {
                if let ip = session.guestIP {
                    Text("IP \(ip)").textSelection(.enabled)
                    ForEach(session.config.portForwards, id: \.hostPort) { pf in
                        Text("localhost:\(pf.hostPort) → \(pf.guestPort)")
                    }
                } else if session.machine != nil {
                    Text("Waiting for the guest's IP address…")
                }
            } else {
                Text("No network")
            }
            if !session.config.sharedFolders.isEmpty {
                Text("Shared folders: mount -t virtiofs vesper /mnt/vesper")
                    .textSelection(.enabled)
            }
            Spacer()
            if let notice = session.notice {
                Text(notice).foregroundStyle(.orange).lineLimit(1).help(notice)
                Button("Dismiss") { session.notice = nil }.buttonStyle(.borderless)
            } else if session.machine != nil {
                Text(model.captured
                     ? "Captured · \(model.releaseLabel) releases"
                     : (session.config.captureOnClick ? "Click inside to capture" : "Use Capture to lock the cursor"))
            }
        }
        .font(.system(size: 11))
        .foregroundStyle(.secondary)
        .padding(.horizontal, 12)
        .padding(.vertical, 5)
        .background(.bar)
    }

    private var installerName: String {
        guard let path = session.config.installerPath else { return "installer" }
        return (path as NSString).lastPathComponent
    }

    private var isFailed: Bool {
        if case .failed = session.phase { return true }
        return false
    }

    private var phaseColor: Color {
        switch session.phase {
        case .running: .green
        case .paused: .yellow
        case .failed: .red
        case .stopped: .gray
        default: .orange
        }
    }

    private func restore(_ snap: IvSnapshot) {
        Task {
            if session.machine != nil { await session.forceStop() }
            do { try await session.restoreSnapshot(snap) } catch { snapshotError = error.localizedDescription }
        }
    }
}

/// Hosts the long-lived console view (owned by the model, so SwiftUI
/// re-renders never recreate it and drop the display).
private struct ConsoleViewHost: NSViewRepresentable {
    let view: CapturingVirtualMachineView

    func makeNSView(context: Context) -> CapturingVirtualMachineView { view }
    func updateNSView(_ nsView: CapturingVirtualMachineView, context: Context) {}
}

/// Asks for an installer image.
@MainActor
func chooseInstallerImage() -> String? {
    let panel = NSOpenPanel()
    panel.title = "Choose an installer image"
    panel.message = "Pick an ARM64 (aarch64) .iso or raw .img installer."
    panel.allowsMultipleSelection = false
    panel.canChooseDirectories = false
    var types: [UTType] = [.diskImage]
    if let iso = UTType(filenameExtension: "iso") { types.append(iso) }
    if let img = UTType(filenameExtension: "img") { types.append(img) }
    panel.allowedContentTypes = types
    return panel.runModal() == .OK ? panel.url?.path : nil
}

func formatMemory(_ mib: UInt64) -> String {
    mib % 1024 == 0 ? "\(mib / 1024) GB" : String(format: "%.1f GB", Double(mib) / 1024)
}
