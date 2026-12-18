import AppKit
import SwiftUI
import VesperCore

/// Create / edit form for an interactive VM. Sizing, validation and installer
/// hints come from the Rust core (`iv*`); this view only binds fields.
struct VirtualMachineSettingsSheet: View {
    enum Mode {
        case create
        case edit(IvMachineConfig, running: Bool)
    }

    let mode: Mode
    private let installOnly: Bool
    private let close: (() -> Void)?
    /// Returns an error message to keep the sheet open, or nil to close it.
    let onSave: (IvMachineConfig) -> String?

    @Environment(\.dismiss) private var dismiss
    @State private var draft: IvMachineConfig
    @State private var saveError: String?
    @State private var newHostPort = ""
    @State private var newGuestPort = ""
    private let limits = VirtualMachineLibrary.hostLimits()
    private let existingDisk: UInt32?
    private let running: Bool

    init(mode: Mode, installOnly: Bool = false, close: (() -> Void)? = nil, onSave: @escaping (IvMachineConfig) -> String?) {
        self.mode = mode
        self.installOnly = installOnly
        self.close = close
        self.onSave = onSave
        switch mode {
        case .create:
            var seed = Data(count: 6)
            for i in 0..<6 { seed[i] = UInt8.random(in: 0...255) }
            let cfg = ivNewMachineConfig(
                req: IvNewMachineRequest(
                    id: UUID().uuidString.lowercased(),
                    name: "",
                    guestOs: .linux,
                    installerPath: nil,
                    macSeed: seed,
                    createdAtMs: Int64(Date().timeIntervalSince1970 * 1000)
                ),
                limits: VirtualMachineLibrary.hostLimits()
            )
            _draft = State(initialValue: cfg)
            existingDisk = nil
            running = false
        case .edit(let cfg, let isRunning):
            _draft = State(initialValue: cfg)
            existingDisk = cfg.diskGib
            running = isRunning
        }
    }

    private var isCreate: Bool {
        if case .create = mode { return true }
        return false
    }

    private var issues: [IvIssue] {
        ivValidateConfig(cfg: draft, limits: limits, existingDiskGib: existingDisk)
    }

    private func finish() {
        if let close { close() } else { dismiss() }
    }

    static func readyToInstall(_ draft: IvMachineConfig) -> Bool {
        guard let path = draft.installerPath, draft.installerAttached else { return false }
        return ivInspectInstaller(path: path).arch != .x8664
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Group {
                if installOnly {
                    HStack(spacing: 12) {
                        Image(systemName: "laptopcomputer").font(.title)
                        VStack(alignment: .leading, spacing: 2) {
                            Text("Install from ISO").font(.system(size: 16, weight: .semibold))
                            Text("On this Mac · Apple silicon").foregroundStyle(.secondary)
                        }
                    }
                } else {
                    Text(isCreate ? "New Virtual Machine" : "\(draft.name) Settings")
                        .font(.system(size: 16, weight: .semibold))
                }
            }
            .padding([.horizontal, .top], 20)
            .padding(.bottom, 8)
            if running {
                Text("The VM is running. Hardware, display and device changes apply at the next start; input and port-forward changes apply now.")
                    .font(.system(size: 11))
                    .foregroundStyle(.orange)
                    .padding(.horizontal, 20)
            }
            Form {
                if installOnly {
                    installerSection
                    Section {
                        TextField("Name", text: $draft.name)
                        sizing
                    }
                    DisclosureGroup("Advanced settings") {
                        guestPicker
                        audioSettings
                        deviceSettings
                    }
                } else {
                    Section("General") {
                        TextField("Name", text: $draft.name)
                        guestPicker
                    }
                    installerSection
                    Section("Hardware") {
                        sizing
                        audioSettings
                    }
                    deviceSettings
                }
            }
            .formStyle(.grouped)

            let found = issues
            if !found.isEmpty || saveError != nil {
                VStack(alignment: .leading, spacing: 4) {
                    if let saveError {
                        Label(saveError, systemImage: "xmark.octagon.fill").foregroundStyle(.red)
                    }
                    ForEach(Array(found.enumerated()), id: \.offset) { _, issue in
                        Label(issue.message, systemImage: issue.blocking ? "xmark.octagon.fill" : "exclamationmark.triangle.fill")
                            .foregroundStyle(issue.blocking ? .red : .orange)
                    }
                }
                .font(.system(size: 11))
                .padding(.horizontal, 20)
                .padding(.vertical, 8)
            }

            HStack {
                Spacer()
                Button("Cancel") { finish() }
                    .keyboardShortcut(.cancelAction)
                Button(isCreate ? "Create and Start" : "Save") {
                    if let error = onSave(draft) {
                        saveError = error
                    } else {
                        finish()
                    }
                }
                .keyboardShortcut(.defaultAction)
                .buttonStyle(.borderedProminent)
                .disabled(issues.contains(where: \.blocking) || (installOnly && !Self.readyToInstall(draft)))
            }
            .padding(20)
        }
        .frame(width: installOnly ? 500 : 560, height: installOnly ? 550 : 720)
        .background(Color(nsColor: .windowBackgroundColor))
    }

    @ViewBuilder private var deviceSettings: some View {
        displaySection
        inputSection
        sharingSection
        networkSection
    }

    // MARK: - Sections

    private var guestPicker: some View {
        Picker("Guest OS", selection: $draft.guestOs) {
            Text("Linux").tag(IvGuestOs.linux)
            Text("Windows").tag(IvGuestOs.windows)
            Text("Other").tag(IvGuestOs.other)
        }
        .disabled(!isCreate)
    }

    private var installerSection: some View {
        Section {
            HStack {
                Text(draft.installerPath.map { ($0 as NSString).lastPathComponent } ?? (installOnly ? "Choose an ARM64 installer" : "None"))
                    .foregroundStyle(draft.installerPath == nil ? .secondary : .primary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .help(draft.installerPath ?? "")
                Spacer()
                Button(installOnly ? "Choose ISO…" : "Choose…") { chooseInstaller() }
                if draft.installerPath != nil {
                    Button("Clear") {
                        draft.installerPath = nil
                        draft.installerAttached = false
                    }
                }
            }
            if !installOnly {
                Toggle("Attach at next start", isOn: $draft.installerAttached)
                    .disabled(draft.installerPath == nil)
            }
            if let path = draft.installerPath {
                let info = ivInspectInstaller(path: path)
                LabeledContent("Detected", value: "\(osName(info.guestOs)) · \(archName(info.arch))")
            }
        } header: {
            Text("Installer image")
        } footer: {
            if installOnly {
                Text("The disk grows as you use it. Eject the ISO from the console after installation.")
            } else {
                Text("Attached as a USB drive. The VM boots it while the disk is empty; eject it from the console once the OS is installed.")
            }
        }
    }

    @ViewBuilder private var sizing: some View {
        Stepper(value: cpuBinding, in: Int(max(limits.minCpuCount, 1))...Int(max(min(limits.maxCpuCount, limits.hostCpuCount), 1))) {
            LabeledContent("CPU cores", value: "\(draft.cpuCount) of \(limits.hostCpuCount)")
        }
        Stepper(value: memoryGbBinding, in: 1...maxMemoryGb) {
            LabeledContent("Memory", value: formatMemory(draft.memoryMib))
        }
        Stepper(value: diskBinding, in: Int(existingDisk ?? 8)...4096, step: 8) {
            LabeledContent("Disk", value: "\(draft.diskGib) GB")
        }
        .disabled(running)
    }

    @ViewBuilder private var audioSettings: some View {
        Toggle("Sound output", isOn: $draft.audioOutput)
        Toggle("Microphone input", isOn: $draft.microphoneInput)
    }

    private var displaySection: some View {
        Section {
            Toggle("Resize the guest display with the window", isOn: $draft.autoResizeDisplay)
            Picker("Scaling", selection: $draft.displayScaling) {
                Text("Retina (sharp, guest uses 2× UI)").tag(IvDisplayScaling.retina)
                Text("Standard (larger UI, softer text)").tag(IvDisplayScaling.standard)
            }
            if !draft.autoResizeDisplay {
                HStack {
                    TextField("Width", value: $draft.displayWidth, format: .number.grouping(.never))
                    Text("×")
                    TextField("Height", value: $draft.displayHeight, format: .number.grouping(.never))
                    Text("pixels").foregroundStyle(.secondary)
                }
            }
        } header: {
            Text("Display")
        } footer: {
            Text("Resizing needs a guest graphics driver that supports it (most Linux desktops do). Other guests keep a fixed size, scaled to fit the window.")
        }
    }

    private var inputSection: some View {
        Section {
            Toggle("Capture the cursor when I click inside the console", isOn: $draft.captureOnClick)
            Toggle("Send system shortcuts (⌘Tab, ⌘Space…) to the guest while captured", isOn: $draft.captureSystemKeys)
            LabeledContent("Release shortcut") {
                ReleaseShortcutRecorder(shortcut: $draft.releaseShortcut)
            }
        } header: {
            Text("Mouse and keyboard")
        } footer: {
            Text("A modifier-only shortcut releases when you let go of the keys without pressing anything else, so guest shortcuts with the same modifiers still work.")
        }
    }

    private var sharingSection: some View {
        Section {
            Toggle("Share the clipboard", isOn: $draft.clipboardSharing)
            ForEach(Array(draft.sharedFolders.enumerated()), id: \.offset) { index, folder in
                HStack {
                    VStack(alignment: .leading, spacing: 1) {
                        Text(folder.name.isEmpty ? (folder.hostPath as NSString).lastPathComponent : folder.name)
                        Text(folder.hostPath).font(.system(size: 10)).foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle)
                    }
                    Spacer()
                    Toggle("Read-only", isOn: Binding(
                        get: { draft.sharedFolders[safe: index]?.readOnly ?? false },
                        set: { if draft.sharedFolders.indices.contains(index) { draft.sharedFolders[index].readOnly = $0 } }
                    ))
                    .toggleStyle(.checkbox)
                    Button {
                        draft.sharedFolders.remove(at: index)
                    } label: {
                        Image(systemName: "minus.circle")
                    }
                    .buttonStyle(.borderless)
                }
            }
            Button("Add Shared Folder…") { addSharedFolder() }
        } header: {
            Text("Sharing")
        } footer: {
            Text("Clipboard sharing needs spice-vdagent (Linux) or the SPICE guest tools (Windows) in the guest. Shared folders appear under one virtiofs mount: mount -t virtiofs vesper /mnt/vesper.")
        }
    }

    private var networkSection: some View {
        Section {
            Toggle("Network (NAT)", isOn: $draft.networkEnabled)
            ForEach(Array(draft.portForwards.enumerated()), id: \.offset) { index, pf in
                HStack {
                    Text("localhost:\(String(pf.hostPort)) → guest port \(String(pf.guestPort))")
                    Spacer()
                    Button {
                        draft.portForwards.remove(at: index)
                    } label: {
                        Image(systemName: "minus.circle")
                    }
                    .buttonStyle(.borderless)
                }
            }
            HStack {
                TextField("Mac port", text: $newHostPort).frame(width: 90)
                Text("→")
                TextField("Guest port", text: $newGuestPort).frame(width: 90)
                Spacer()
                Button("Add Forward") {
                    if let h = UInt16(newHostPort), let g = UInt16(newGuestPort) {
                        draft.portForwards.append(IvPortForward(hostPort: h, guestPort: g))
                        newHostPort = ""
                        newGuestPort = ""
                    }
                }
                .disabled(UInt16(newHostPort) == nil || UInt16(newGuestPort) == nil)
            }
            .disabled(!draft.networkEnabled)
        } header: {
            Text("Network")
        } footer: {
            Text("The guest is also reachable at its own IP address (shown in the console) from this Mac.")
        }
    }

    // MARK: - Bindings and actions

    private var cpuBinding: Binding<Int> {
        Binding(get: { Int(draft.cpuCount) }, set: { draft.cpuCount = UInt32($0) })
    }

    private var maxMemoryGb: Int {
        max(1, Int(min(limits.maxMemoryMib, limits.hostMemoryMib > 2048 ? limits.hostMemoryMib - 2048 : limits.hostMemoryMib) / 1024))
    }

    private var memoryGbBinding: Binding<Int> {
        Binding(get: { max(1, Int(draft.memoryMib / 1024)) }, set: { draft.memoryMib = UInt64($0) * 1024 })
    }

    private var diskBinding: Binding<Int> {
        Binding(get: { Int(draft.diskGib) }, set: { draft.diskGib = UInt32($0) })
    }

    private func chooseInstaller() {
        guard let path = chooseInstallerImage() else { return }
        let previousName = draft.installerPath.map { ivInspectInstaller(path: $0).suggestedName }
        draft.installerPath = path
        draft.installerAttached = true
        guard isCreate else { return }
        // Fill in the guest type and sizes the image suggests.
        let info = ivInspectInstaller(path: path)
        let fresh = ivNewMachineConfig(
            req: IvNewMachineRequest(
                id: draft.id,
                name: "",
                guestOs: info.guestOs,
                installerPath: path,
                macSeed: Data(),
                createdAtMs: draft.createdAtMs
            ),
            limits: limits
        )
        if draft.name.trimmingCharacters(in: .whitespaces).isEmpty || draft.name == "Virtual Machine" || draft.name == previousName {
            draft.name = fresh.name
        }
        if draft.guestOs != info.guestOs {
            draft.guestOs = info.guestOs
            draft.cpuCount = fresh.cpuCount
            draft.memoryMib = fresh.memoryMib
            draft.diskGib = fresh.diskGib
        }
    }

    private func addSharedFolder() {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = true
        panel.prompt = "Share"
        guard panel.runModal() == .OK else { return }
        for url in panel.urls {
            draft.sharedFolders.append(IvSharedFolder(name: url.lastPathComponent, hostPath: url.path, readOnly: false))
        }
        draft = ivNormalizeConfig(cfg: draft, limits: limits)
    }

    private func osName(_ os: IvGuestOs) -> String {
        switch os {
        case .linux: "Linux"
        case .windows: "Windows"
        case .other: "Unknown OS"
        }
    }

    private func archName(_ arch: IvIsoArch) -> String {
        switch arch {
        case .arm64: "ARM64"
        case .x8664: "x86-64 (won't boot)"
        case .unknown: "architecture unknown"
        }
    }
}

private extension Array {
    subscript(safe index: Int) -> Element? { indices.contains(index) ? self[index] : nil }
}

/// Shows the release shortcut and records a new one: hold modifiers and let
/// go for a modifier-only shortcut, or press a key while holding them.
struct ReleaseShortcutRecorder: View {
    @Binding var shortcut: IvReleaseShortcut
    @State private var recording = false
    @State private var monitor: Any?
    @State private var peak: NSEvent.ModifierFlags = []

    var body: some View {
        HStack(spacing: 8) {
            Text(recording ? "Press keys…" : ivReleaseShortcutLabel(shortcut: shortcut))
                .font(.system(size: 13, weight: .medium, design: .rounded))
                .frame(minWidth: 70)
                .padding(.horizontal, 8)
                .padding(.vertical, 3)
                .background(RoundedRectangle(cornerRadius: 5).fill(recording ? Color.accentColor.opacity(0.2) : Color.secondary.opacity(0.12)))
            Button(recording ? "Cancel" : "Record") {
                recording ? stop() : start()
            }
            if shortcut != IvReleaseShortcut(control: true, option: true, command: false, shift: false, keyCode: nil, keyLabel: nil) {
                Button("Reset") {
                    shortcut = IvReleaseShortcut(control: true, option: true, command: false, shift: false, keyCode: nil, keyLabel: nil)
                }
            }
        }
        .onDisappear { stop() }
    }

    private static let mask: NSEvent.ModifierFlags = [.control, .option, .command, .shift]

    private func start() {
        peak = []
        recording = true
        monitor = NSEvent.addLocalMonitorForEvents(matching: [.keyDown, .flagsChanged]) { event in
            handle(event)
            return nil
        }
    }

    private func stop() {
        if let monitor { NSEvent.removeMonitor(monitor) }
        monitor = nil
        recording = false
    }

    private func handle(_ event: NSEvent) {
        let mods = event.modifierFlags.intersection(Self.mask)
        switch event.type {
        case .keyDown:
            if event.keyCode == 53, mods.isEmpty { stop(); return } // Esc cancels
            guard !mods.isEmpty else { return }
            let candidate = IvReleaseShortcut(
                control: mods.contains(.control),
                option: mods.contains(.option),
                command: mods.contains(.command),
                shift: mods.contains(.shift),
                keyCode: event.keyCode,
                keyLabel: Self.keyLabel(event)
            )
            accept(candidate)
        case .flagsChanged:
            if mods.isSuperset(of: peak) {
                peak = mods
            } else if mods.isEmpty, !peak.isEmpty {
                let candidate = IvReleaseShortcut(
                    control: peak.contains(.control),
                    option: peak.contains(.option),
                    command: peak.contains(.command),
                    shift: peak.contains(.shift),
                    keyCode: nil,
                    keyLabel: nil
                )
                peak = []
                accept(candidate)
            }
        default:
            break
        }
    }

    private func accept(_ candidate: IvReleaseShortcut) {
        // Keep recording until the shortcut is one that can't be typed by accident.
        guard !ivValidateReleaseShortcut(shortcut: candidate).contains(where: \.blocking) else { return }
        shortcut = candidate
        stop()
    }

    private static func keyLabel(_ event: NSEvent) -> String {
        switch event.keyCode {
        case 53: "Esc"
        case 49: "Space"
        case 36: "Return"
        case 48: "Tab"
        case 51: "Delete"
        case 123: "←"
        case 124: "→"
        case 125: "↓"
        case 126: "↑"
        default: (event.charactersIgnoringModifiers ?? "?").uppercased()
        }
    }
}
