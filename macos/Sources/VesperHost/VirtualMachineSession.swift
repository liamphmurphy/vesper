import AppKit
import Foundation
import Observation
import Virtualization
import VesperCore

/// One interactive VM's live machine: lifecycle, installer hot-plug,
/// snapshots, suspend-on-quit, display reconfiguration and guest networking.
///
/// Every `VZVirtualMachine` here is created on the main queue (the
/// `VZVirtualMachineView` console requires it), so the session is
/// `@MainActor` and wraps VZ's completion handlers, which run on that queue.
@MainActor
@Observable
final class VirtualMachineSession: NSObject {
    enum Phase: Equatable {
        case stopped
        case starting
        case running
        case paused
        case stopping
        case saving
        case restoring
        case failed(String)

        var isLive: Bool { self == .running || self == .paused }
        var label: String {
            switch self {
            case .stopped: "Stopped"
            case .starting: "Starting"
            case .running: "Running"
            case .paused: "Paused"
            case .stopping: "Shutting down"
            case .saving: "Saving"
            case .restoring: "Restoring"
            case .failed: "Failed"
            }
        }
    }

    private(set) var config: IvMachineConfig
    let paths: IvBundlePaths
    private(set) var phase: Phase = .stopped
    private(set) var machine: VZVirtualMachine?
    /// Whether the installer is attached to the running machine right now.
    private(set) var installerInserted = false
    private(set) var guestIP: String?
    /// Last non-fatal problem (display reconfigure refused, port in use …).
    var notice: String?

    @ObservationIgnored private var installerDevice: VZUSBMassStorageDevice?
    @ObservationIgnored private var forwarders: [PortForwarder] = []
    @ObservationIgnored private var ipPoll: Task<Void, Never>?
    @ObservationIgnored private var lastDisplaySize: IvDisplaySize?
    @ObservationIgnored private var displayRetry: Task<Void, Never>?
    @ObservationIgnored private let onConfigChange: (IvMachineConfig) -> Void

    init(config: IvMachineConfig, paths: IvBundlePaths, onConfigChange: @escaping (IvMachineConfig) -> Void) {
        self.config = config
        self.paths = paths
        self.onConfigChange = onConfigChange
        super.init()
    }

    /// Path of the machine state saved by Suspend; the next start resumes from it.
    static func suspendedPath(in paths: IvBundlePaths) -> String { paths.bundleDir + "/suspended.vzvmsave" }
    var suspendedStatePath: String { Self.suspendedPath(in: paths) }
    var isSuspended: Bool { FileManager.default.fileExists(atPath: suspendedStatePath) }

    /// Replaces the stored config (from the settings sheet). Hardware changes
    /// take effect on the next boot.
    func update(config newConfig: IvMachineConfig) {
        config = newConfig
        if phase.isLive { restartForwarders() }
    }

    // MARK: - Lifecycle

    func start() async {
        guard machine == nil, phase == .stopped || isFailed else { return }
        phase = .starting
        notice = nil
        do {
            let built = try VirtualMachineConfigurationBuilder.make(config, paths: paths)
            let vm = VZVirtualMachine(configuration: built.configuration)
            vm.delegate = self
            machine = vm
            installerInserted = built.installerAttached
            if built.installerAttached {
                installerDevice = vm.usbControllers.first?.usbDevices.compactMap { $0 as? VZUSBMassStorageDevice }.first
            }
            if isSuspended {
                phase = .restoring
                do {
                    try await restoreState(vm, from: suspendedStatePath)
                    try await resume(vm)
                } catch {
                    // A saved state that no longer matches the hardware can't
                    // be resumed; fall back to a cold boot rather than strand
                    // the VM.
                    notice = "Couldn't resume the suspended state (\(error.localizedDescription)); started fresh."
                    try? FileManager.default.removeItem(atPath: suspendedStatePath)
                    try await coldStart(vm)
                }
                try? FileManager.default.removeItem(atPath: suspendedStatePath)
            } else {
                try await coldStart(vm)
            }
            phase = .running
            startGuestNetworking()
        } catch {
            teardown()
            phase = .failed(error.localizedDescription)
        }
    }

    func pause() async {
        guard let vm = machine, vm.canPause else { return }
        do {
            try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
                vm.pause { cont.resume(with: $0) }
            }
            phase = .paused
        } catch {
            notice = "Couldn't pause: \(error.localizedDescription)"
        }
    }

    func resume() async {
        guard let vm = machine, vm.canResume else { return }
        do {
            try await resume(vm)
            phase = .running
        } catch {
            notice = "Couldn't resume: \(error.localizedDescription)"
        }
    }

    /// Asks the guest to shut down (ACPI power button).
    func requestShutdown() {
        guard let vm = machine, vm.canRequestStop else { return }
        do {
            try vm.requestStop()
            phase = .stopping
        } catch {
            notice = "The guest didn't accept the shutdown request: \(error.localizedDescription)"
        }
    }

    /// Cuts power immediately, like holding the power button.
    func forceStop() async {
        guard let vm = machine else { return }
        if vm.canStop {
            await withCheckedContinuation { (cont: CheckedContinuation<Void, Never>) in
                vm.stop { _ in cont.resume() }
            }
        }
        teardown()
        phase = .stopped
    }

    func restart() async {
        await forceStop()
        await start()
    }

    /// Requests a clean shutdown and waits up to `timeout`, then cuts power.
    func shutdown(timeout: Duration) async {
        guard machine != nil else { return }
        requestShutdown()
        let deadline = ContinuousClock.now + timeout
        while machine != nil, ContinuousClock.now < deadline {
            try? await Task.sleep(for: .milliseconds(250))
        }
        if machine != nil { await forceStop() }
    }

    /// Saves memory and device state to the bundle and stops; the next
    /// `start()` resumes exactly where the guest was.
    func suspend() async throws {
        guard let vm = machine else { return }
        try saveRestoreSupported()
        phase = .saving
        do {
            if vm.state == .running {
                try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
                    vm.pause { cont.resume(with: $0) }
                }
            }
            try await saveState(vm, to: suspendedStatePath)
        } catch {
            phase = vm.state == .paused ? .paused : .running
            throw error
        }
        if vm.canStop {
            await withCheckedContinuation { (cont: CheckedContinuation<Void, Never>) in
                vm.stop { _ in cont.resume() }
            }
        }
        teardown()
        phase = .stopped
    }

    /// Whether this VM's devices allow saving machine state.
    var canSaveState: Bool { (try? saveRestoreSupported()) != nil }

    // MARK: - Installer

    /// Attaches the installer (optionally switching to a new image) to the
    /// running guest, or marks it for the next boot when stopped.
    func insertInstaller(path: String? = nil) async {
        var next = config
        if let path { next.installerPath = path }
        guard let iso = next.installerPath else {
            notice = "Choose an installer image first."
            return
        }
        next.installerAttached = true
        persist(next)
        guard let vm = machine, let usb = vm.usbControllers.first else { return }
        if installerInserted { await ejectInstaller(persistChange: false) }
        do {
            let device = VZUSBMassStorageDevice(configuration: try VirtualMachineConfigurationBuilder.installerDeviceConfiguration(path: iso))
            try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
                usb.attach(device: device) { error in
                    if let error { cont.resume(throwing: error) } else { cont.resume() }
                }
            }
            installerDevice = device
            installerInserted = true
        } catch {
            notice = "Couldn't insert the installer: \(error.localizedDescription)"
        }
    }

    /// Detaches the installer from the running guest and keeps it detached on
    /// later boots (the path is remembered for re-inserting).
    func ejectInstaller(persistChange: Bool = true) async {
        if persistChange {
            var next = config
            next.installerAttached = false
            persist(next)
        }
        guard let vm = machine, let usb = vm.usbControllers.first, let device = installerDevice else {
            installerInserted = false
            return
        }
        do {
            try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
                usb.detach(device: device) { error in
                    if let error { cont.resume(throwing: error) } else { cont.resume() }
                }
            }
            installerDevice = nil
            installerInserted = false
        } catch {
            notice = "Couldn't eject the installer: \(error.localizedDescription)"
        }
    }

    // MARK: - Snapshots

    /// Takes a snapshot. While running it pauses the guest, saves memory state
    /// when the devices allow it (a *live* snapshot), clones the disk and EFI
    /// store (APFS copy-on-write), and resumes. When memory state can't be
    /// saved, the disk is still captured while paused, so restoring it is like
    /// a power cut at that moment.
    func takeSnapshot(name: String?) async throws -> IvSnapshot {
        let id = UUID().uuidString.lowercased()
        let snapName = (name?.trimmingCharacters(in: .whitespacesAndNewlines)).flatMap { $0.isEmpty ? nil : $0 }
            ?? ivNextSnapshotName(existing: config.snapshots)
        let sp = ivSnapshotPaths(bundleDir: paths.bundleDir, snapshotId: id)
        let fm = FileManager.default
        try fm.createDirectory(atPath: sp.dir, withIntermediateDirectories: true)

        var live = false
        var resumeAfter = false
        let previous = phase
        if let vm = machine {
            phase = .saving
            if vm.state == .running {
                try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
                    vm.pause { cont.resume(with: $0) }
                }
                resumeAfter = true
            }
            if canSaveState {
                do {
                    try await saveState(vm, to: sp.machineState)
                    live = true
                } catch {
                    notice = "Saved the disk only; memory state couldn't be saved (\(error.localizedDescription))."
                }
            }
        }
        defer {
            if resumeAfter, let vm = machine {
                vm.resume { _ in }
            }
            phase = previous == .saving ? .running : previous
        }
        do {
            try fm.copyItem(atPath: paths.disk, toPath: sp.disk)
            try fm.copyItem(atPath: paths.efiVariables, toPath: sp.efiVariables)
        } catch {
            try? fm.removeItem(atPath: sp.dir)
            throw error
        }
        let snapshot = IvSnapshot(
            id: id,
            name: snapName,
            createdAtMs: Int64(Date().timeIntervalSince1970 * 1000),
            live: live
        )
        var next = config
        next.snapshots.append(snapshot)
        persist(next)
        return snapshot
    }

    /// Rolls the VM back to a snapshot. The VM must be stopped; a live
    /// snapshot resumes the saved session, a disk snapshot cold-boots.
    func restoreSnapshot(_ snapshot: IvSnapshot) async throws {
        guard machine == nil else {
            throw VirtualMachineError.message("Stop the VM before restoring a snapshot.")
        }
        let sp = ivSnapshotPaths(bundleDir: paths.bundleDir, snapshotId: snapshot.id)
        let fm = FileManager.default
        phase = .restoring
        do {
            try replaceItem(at: paths.disk, withCopyOf: sp.disk)
            try replaceItem(at: paths.efiVariables, withCopyOf: sp.efiVariables)
            try? fm.removeItem(atPath: suspendedStatePath)
            if snapshot.live, fm.fileExists(atPath: sp.machineState) {
                try fm.copyItem(atPath: sp.machineState, toPath: suspendedStatePath)
            }
        } catch {
            phase = .failed("Restore failed: \(error.localizedDescription)")
            throw error
        }
        phase = .stopped
        if snapshot.live { await start() }
    }

    func deleteSnapshot(_ snapshot: IvSnapshot) throws {
        let sp = ivSnapshotPaths(bundleDir: paths.bundleDir, snapshotId: snapshot.id)
        if FileManager.default.fileExists(atPath: sp.dir) {
            try FileManager.default.removeItem(atPath: sp.dir)
        }
        var next = config
        next.snapshots.removeAll { $0.id == snapshot.id }
        persist(next)
    }

    // MARK: - Display

    /// Resizes the guest display. Guests without a virtio-gpu driver that
    /// supports mode changes (Windows, firmware screens) refuse; the console
    /// then scales the fixed framebuffer instead.
    func reconfigureDisplay(_ size: IvDisplaySize) {
        guard size != lastDisplaySize else { return }
        displayRetry?.cancel()
        if tryReconfigure(size) { return }
        // Refused before the guest's graphics driver loads (firmware, early
        // boot). Keep retrying quietly for a couple of minutes.
        displayRetry = Task { [weak self] in
            for _ in 0..<60 {
                try? await Task.sleep(for: .seconds(2))
                guard !Task.isCancelled, let self else { return }
                if self.tryReconfigure(size) { return }
            }
        }
    }

    private func tryReconfigure(_ size: IvDisplaySize) -> Bool {
        guard phase == .running, let display = machine?.graphicsDevices.first?.displays.first else { return false }
        do {
            try display.reconfigure(sizeInPixels: CGSize(width: Int(size.widthPx), height: Int(size.heightPx)))
            lastDisplaySize = size
            return true
        } catch {
            return false
        }
    }

    // MARK: - Guest networking

    private func startGuestNetworking() {
        guestIP = nil
        ipPoll?.cancel()
        guard config.networkEnabled else { return }
        let mac = config.macAddress
        ipPoll = Task { [weak self] in
            while !Task.isCancelled {
                let leases = (try? String(contentsOfFile: "/var/db/dhcpd_leases", encoding: .utf8)) ?? ""
                let ip = ivGuestIpFromLeases(leases: leases, macAddress: mac)
                guard let self else { return }
                if ip != self.guestIP {
                    self.guestIP = ip
                    self.restartForwarders()
                }
                // Poll quickly until the guest has an address, then slowly to
                // catch DHCP renewals onto a new address.
                try? await Task.sleep(for: ip == nil ? .seconds(3) : .seconds(30))
            }
        }
    }

    private func restartForwarders() {
        forwarders.forEach { $0.stop() }
        forwarders = []
        guard let ip = guestIP, config.networkEnabled else { return }
        var failures: [String] = []
        for rule in config.portForwards {
            let fwd = PortForwarder(hostPort: rule.hostPort, guestHost: ip, guestPort: rule.guestPort)
            do {
                try fwd.start()
                forwarders.append(fwd)
            } catch {
                failures.append("\(rule.hostPort)")
            }
        }
        if !failures.isEmpty {
            notice = "Couldn't listen on Mac port \(failures.joined(separator: ", ")) (already in use?)."
        }
    }

    // MARK: - Helpers

    private var isFailed: Bool {
        if case .failed = phase { return true }
        return false
    }

    private func coldStart(_ vm: VZVirtualMachine) async throws {
        try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
            vm.start { cont.resume(with: $0) }
        }
    }

    private func resume(_ vm: VZVirtualMachine) async throws {
        try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
            vm.resume { cont.resume(with: $0) }
        }
    }

    private func saveState(_ vm: VZVirtualMachine, to path: String) async throws {
        try? FileManager.default.removeItem(atPath: path)
        try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
            vm.saveMachineStateTo(url: URL(fileURLWithPath: path)) { error in
                if let error { cont.resume(throwing: error) } else { cont.resume() }
            }
        }
    }

    private func restoreState(_ vm: VZVirtualMachine, from path: String) async throws {
        try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
            vm.restoreMachineStateFrom(url: URL(fileURLWithPath: path)) { error in
                if let error { cont.resume(throwing: error) } else { cont.resume() }
            }
        }
    }

    private func saveRestoreSupported() throws {
        let built = try VirtualMachineConfigurationBuilder.make(config, paths: paths)
        try built.configuration.validateSaveRestoreSupport()
    }

    private func replaceItem(at path: String, withCopyOf source: String) throws {
        let fm = FileManager.default
        let staged = path + ".restoring"
        try? fm.removeItem(atPath: staged)
        try fm.copyItem(atPath: source, toPath: staged)
        _ = try fm.replaceItemAt(URL(fileURLWithPath: path), withItemAt: URL(fileURLWithPath: staged))
    }

    private func persist(_ next: IvMachineConfig) {
        config = next
        onConfigChange(next)
    }

    private func teardown() {
        ipPoll?.cancel()
        ipPoll = nil
        forwarders.forEach { $0.stop() }
        forwarders = []
        guestIP = nil
        machine?.delegate = nil
        machine = nil
        installerDevice = nil
        installerInserted = false
        lastDisplaySize = nil
        displayRetry?.cancel()
        displayRetry = nil
    }
}

extension VirtualMachineSession: VZVirtualMachineDelegate {
    nonisolated func guestDidStop(_ virtualMachine: VZVirtualMachine) {
        MainActor.assumeIsolated {
            teardown()
            phase = .stopped
        }
    }

    nonisolated func virtualMachine(_ virtualMachine: VZVirtualMachine, didStopWithError error: any Error) {
        let message = error.localizedDescription
        MainActor.assumeIsolated {
            teardown()
            phase = .failed(message)
        }
    }
}
