import AppKit
import Foundation
import Observation
import Virtualization
import VesperCore

/// The interactive VMs on this Mac: bundles under
/// `<data dir>/virtual-machines/<id>.vesper-vm/` (config, sparse disk, EFI
/// variable store, machine identifier, snapshots), and the live session for
/// each.
///
/// These are local by nature: the guest's display is a
/// `VZVirtualMachineView` in this app, so they run on the Mac showing them,
/// not on a remote runner.
@MainActor
@Observable
final class VirtualMachineLibrary {
    static let shared = VirtualMachineLibrary()

    struct Entry: Identifiable, Equatable {
        var config: IvMachineConfig
        let paths: IvBundlePaths
        var id: String { config.id }
    }

    private(set) var entries: [Entry] = []
    /// Bundles that couldn't be read (name → reason).
    private(set) var loadErrors: [String: String] = [:]
    private(set) var loaded = false
    private var sessions: [String: VirtualMachineSession] = [:]

    let root: URL

    init(root: URL = StackController.defaultDataDirectory().appendingPathComponent("virtual-machines", isDirectory: true)) {
        self.root = root
    }

    /// Whether this Mac can run interactive VMs at all.
    static var isSupported: Bool { VZVirtualMachine.isSupported }

    static func hostLimits() -> IvHostLimits {
        IvHostLimits(
            hostCpuCount: UInt32(ProcessInfo.processInfo.activeProcessorCount),
            hostMemoryMib: ProcessInfo.processInfo.physicalMemory / (1024 * 1024),
            minCpuCount: UInt32(VZVirtualMachineConfiguration.minimumAllowedCPUCount),
            maxCpuCount: UInt32(VZVirtualMachineConfiguration.maximumAllowedCPUCount),
            minMemoryMib: VZVirtualMachineConfiguration.minimumAllowedMemorySize / (1024 * 1024),
            maxMemoryMib: VZVirtualMachineConfiguration.maximumAllowedMemorySize / (1024 * 1024)
        )
    }

    var runningCount: Int { sessions.values.filter { $0.machine != nil }.count }

    // MARK: - Loading

    func reload() {
        let fm = FileManager.default
        try? fm.createDirectory(at: root, withIntermediateDirectories: true)
        var found: [Entry] = []
        var errors: [String: String] = [:]
        let names = (try? fm.contentsOfDirectory(atPath: root.path)) ?? []
        for name in names where ivIsBundleDirName(name: name) {
            let configPath = root.appendingPathComponent(name).appendingPathComponent("config.json").path
            do {
                let json = try String(contentsOfFile: configPath, encoding: .utf8)
                let config = try ivDecodeConfig(json: json)
                found.append(Entry(config: config, paths: ivBundlePaths(libraryRoot: root.path, id: config.id)))
            } catch {
                errors[name] = error.localizedDescription
            }
        }
        found.sort { $0.config.createdAtMs < $1.config.createdAtMs }
        entries = found
        loadErrors = errors
        loaded = true
        for entry in found { sessions[entry.id]?.update(config: entry.config) }
    }

    func entry(_ id: String) -> Entry? { entries.first { $0.id == id } }

    /// The session for a VM, created on first use.
    func session(for id: String) -> VirtualMachineSession? {
        if let s = sessions[id] { return s }
        guard let entry = entry(id) else { return nil }
        let session = VirtualMachineSession(config: entry.config, paths: entry.paths) { [weak self] cfg in
            self?.save(cfg)
        }
        sessions[id] = session
        return session
    }

    /// The live session only if one exists (for list rows that shouldn't
    /// create sessions just by rendering).
    func existingSession(for id: String) -> VirtualMachineSession? { sessions[id] }

    // MARK: - Create, edit, delete

    /// Creates the bundle: sparse disk, EFI variable store, machine identifier
    /// and config.
    @discardableResult
    func create(_ draft: IvMachineConfig) throws -> Entry {
        let limits = Self.hostLimits()
        let config = ivNormalizeConfig(cfg: draft, limits: limits)
        if let blocking = ivValidateConfig(cfg: config, limits: limits, existingDiskGib: nil).first(where: \.blocking) {
            throw VirtualMachineError.message(blocking.message)
        }
        let paths = ivBundlePaths(libraryRoot: root.path, id: config.id)
        let fm = FileManager.default
        guard !fm.fileExists(atPath: paths.bundleDir) else {
            throw VirtualMachineError.message("A VM with this id already exists.")
        }
        try fm.createDirectory(atPath: paths.snapshotsDir, withIntermediateDirectories: true)
        do {
            try Self.sizeDisk(at: paths.disk, gib: config.diskGib)
            _ = try VZEFIVariableStore(creatingVariableStoreAt: URL(fileURLWithPath: paths.efiVariables), options: [])
            try VZGenericMachineIdentifier().dataRepresentation.write(to: URL(fileURLWithPath: paths.machineIdentifier))
            try write(config, to: paths)
        } catch {
            try? fm.removeItem(atPath: paths.bundleDir)
            throw error
        }
        let entry = Entry(config: config, paths: paths)
        entries.append(entry)
        return entry
    }

    /// Saves edited settings. Disk growth is applied only while the VM is off.
    func save(_ config: IvMachineConfig) {
        guard let index = entries.firstIndex(where: { $0.id == config.id }) else { return }
        let paths = entries[index].paths
        let normalized = ivNormalizeConfig(cfg: config, limits: Self.hostLimits())
        let running = sessions[config.id]?.machine != nil
        var stored = normalized
        if normalized.diskGib > entries[index].config.diskGib {
            if running {
                stored.diskGib = entries[index].config.diskGib
            } else {
                do {
                    try Self.sizeDisk(at: paths.disk, gib: normalized.diskGib)
                } catch {
                    stored.diskGib = entries[index].config.diskGib
                    sessions[config.id]?.notice = "Couldn't grow the disk: \(error.localizedDescription)"
                }
            }
        }
        do {
            try write(stored, to: paths)
        } catch {
            sessions[config.id]?.notice = "Couldn't save settings: \(error.localizedDescription)"
            return
        }
        entries[index].config = stored
        sessions[config.id]?.update(config: stored)
    }

    /// Stops the VM and moves its bundle to the Trash (recoverable).
    func delete(_ id: String) async throws {
        if let session = sessions[id], session.machine != nil { await session.forceStop() }
        VirtualMachineConsoleWindows.shared.close(id: id)
        sessions[id] = nil
        if let entry = entry(id) {
            try FileManager.default.trashItem(at: URL(fileURLWithPath: entry.paths.bundleDir), resultingItemURL: nil)
        }
        entries.removeAll { $0.id == id }
    }

    /// Bytes the sparse disk actually occupies.
    func diskUsageBytes(_ entry: Entry) -> UInt64 {
        let url = URL(fileURLWithPath: entry.paths.disk)
        let values = try? url.resourceValues(forKeys: [.totalFileAllocatedSizeKey])
        return UInt64(values?.totalFileAllocatedSize ?? 0)
    }

    // MARK: - Quit

    /// Asks what to do with running VMs before the app quits. Suspends the
    /// ones that can save state (they resume on next start), shuts down the
    /// rest. Returns false to cancel the quit.
    func prepareToQuit() async -> Bool {
        let live = sessions.values.filter { $0.machine != nil }
        guard !live.isEmpty else { return true }
        let alert = NSAlert()
        alert.messageText = live.count == 1
            ? "\"\(live[0].config.name)\" is running."
            : "\(live.count) virtual machines are running."
        alert.informativeText = "Suspend saves each VM's state so it picks up where it left off next time. VMs that can't be suspended are shut down."
        alert.addButton(withTitle: "Suspend and Quit")
        alert.addButton(withTitle: "Shut Down and Quit")
        alert.addButton(withTitle: "Cancel")
        let choice = alert.runModal()
        if choice == .alertThirdButtonReturn { return false }
        let suspend = choice == .alertFirstButtonReturn
        for session in live {
            if suspend, session.canSaveState, (try? await session.suspend()) != nil { continue }
            await session.shutdown(timeout: .seconds(20))
        }
        return true
    }

    // MARK: - Helpers

    private func write(_ config: IvMachineConfig, to paths: IvBundlePaths) throws {
        let json = ivEncodeConfig(cfg: config)
        try json.write(toFile: paths.config, atomically: true, encoding: .utf8)
    }

    /// Creates or grows a sparse raw disk image (APFS allocates on write).
    private static func sizeDisk(at path: String, gib: UInt32) throws {
        let fm = FileManager.default
        if !fm.fileExists(atPath: path) {
            guard fm.createFile(atPath: path, contents: nil) else {
                throw VirtualMachineError.message("Couldn't create the disk image.")
            }
        }
        let handle = try FileHandle(forWritingTo: URL(fileURLWithPath: path))
        defer { try? handle.close() }
        let target = UInt64(gib) * 1024 * 1024 * 1024
        let current = try handle.seekToEnd()
        if target > current { try handle.truncate(atOffset: target) }
    }
}
