import AppKit
import Foundation
import Testing
import Virtualization
import VesperCore
@testable import VesperHost

@MainActor
@Suite("Interactive virtual machines")
struct VirtualMachineLibraryTests {
    private func tempRoot() -> URL {
        FileManager.default.temporaryDirectory
            .appendingPathComponent("vesper-vm-tests-\(UUID().uuidString)", isDirectory: true)
    }

    private func draft(iso: String? = nil, disk: UInt32 = 16) -> IvMachineConfig {
        var cfg = ivNewMachineConfig(
            req: IvNewMachineRequest(
                id: UUID().uuidString.lowercased(),
                name: "Test VM",
                guestOs: .linux,
                installerPath: iso,
                macSeed: Data([1, 2, 3, 4, 5, 6]),
                createdAtMs: 1
            ),
            limits: VirtualMachineLibrary.hostLimits()
        )
        cfg.diskGib = disk
        cfg.memoryMib = 2048
        cfg.cpuCount = 2
        return cfg
    }

    @Test("Creating a VM writes a complete bundle with a sparse disk")
    func createWritesBundle() throws {
        let root = tempRoot()
        defer { try? FileManager.default.removeItem(at: root) }
        let library = VirtualMachineLibrary(root: root)
        let entry = try library.create(draft())

        let fm = FileManager.default
        for path in [entry.paths.config, entry.paths.disk, entry.paths.efiVariables, entry.paths.machineIdentifier] {
            #expect(fm.fileExists(atPath: path), "missing \(path)")
        }
        let attrs = try fm.attributesOfItem(atPath: entry.paths.disk)
        let expected: UInt64 = 16 << 30
        #expect((attrs[.size] as? NSNumber)?.uint64Value == expected)
        // Sparse: a 16 GB image allocates almost nothing until the guest writes.
        #expect(library.diskUsageBytes(entry) < 64 * 1024 * 1024)

        // A fresh library reads the same VM back.
        let reloaded = VirtualMachineLibrary(root: root)
        reloaded.reload()
        #expect(reloaded.entries.map(\.config) == [entry.config])
        #expect(reloaded.loadErrors.isEmpty)
    }

    @Test("Saving grows the disk and persists settings; it never shrinks")
    func saveGrowsDisk() throws {
        let root = tempRoot()
        defer { try? FileManager.default.removeItem(at: root) }
        let library = VirtualMachineLibrary(root: root)
        let entry = try library.create(draft(disk: 8))
        var cfg = entry.config
        cfg.diskGib = 24
        cfg.name = "Renamed"
        library.save(cfg)
        let size = (try FileManager.default.attributesOfItem(atPath: entry.paths.disk)[.size] as? NSNumber)?.uint64Value
        let expected: UInt64 = 24 << 30
        #expect(size == expected)
        #expect(library.entry(entry.id)?.config.name == "Renamed")

        let reloaded = VirtualMachineLibrary(root: root)
        reloaded.reload()
        #expect(reloaded.entry(entry.id)?.config.diskGib == 24)
    }

    @Test("Blocking validation issues refuse to create a bundle")
    func createRejectsInvalid() {
        let root = tempRoot()
        defer { try? FileManager.default.removeItem(at: root) }
        let library = VirtualMachineLibrary(root: root)
        var cfg = draft()
        cfg.installerAttached = true
        cfg.installerPath = "relative/path.iso"
        #expect(throws: VirtualMachineError.self) { try library.create(cfg) }
        #expect(library.entries.isEmpty)
    }

    @Test("A created bundle builds a valid VZ configuration with the installer on USB")
    func builderProducesValidConfiguration() throws {
        let root = tempRoot()
        defer { try? FileManager.default.removeItem(at: root) }
        let iso = root.appendingPathComponent("ubuntu-24.04-live-server-arm64.iso")
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        // A small raw image stands in for the ISO.
        FileManager.default.createFile(atPath: iso.path, contents: Data(count: 1024 * 1024))
        let shared = root.appendingPathComponent("share", isDirectory: true)
        try FileManager.default.createDirectory(at: shared, withIntermediateDirectories: true)

        let library = VirtualMachineLibrary(root: root.appendingPathComponent("vms"))
        var cfg = draft(iso: iso.path)
        cfg.sharedFolders = [IvSharedFolder(name: "share", hostPath: shared.path, readOnly: true)]
        let entry = try library.create(cfg)

        let built = try VirtualMachineConfigurationBuilder.make(entry.config, paths: entry.paths, validate: false)
        let vz = built.configuration
        #expect(built.installerAttached)
        #expect(vz.bootLoader is VZEFIBootLoader)
        #expect(vz.usbControllers.count == 1)
        #expect(vz.usbControllers.first?.usbDevices.count == 1)
        #expect(vz.storageDevices.first is VZVirtioBlockDeviceConfiguration)
        #expect(vz.graphicsDevices.first is VZVirtioGraphicsDeviceConfiguration)
        #expect(vz.pointingDevices.first is VZUSBScreenCoordinatePointingDeviceConfiguration)
        #expect(vz.consoleDevices.count == 1) // SPICE clipboard agent
        #expect((vz.directorySharingDevices.first as? VZVirtioFileSystemDeviceConfiguration)?.tag == "vesper")
        #expect((vz.networkDevices.first as? VZVirtioNetworkDeviceConfiguration)?.macAddress.string == entry.config.macAddress)

        // Windows guests get NVMe (inbox drivers) instead of virtio-blk.
        var windows = entry.config
        windows.guestOs = .windows
        windows.installerAttached = false
        let builtWindows = try VirtualMachineConfigurationBuilder.make(windows, paths: entry.paths, validate: false)
        #expect(builtWindows.configuration.storageDevices.first is VZNVMExpressControllerDeviceConfiguration)
        #expect(builtWindows.configuration.usbControllers.first?.usbDevices.isEmpty == true)
        #expect(!builtWindows.installerAttached)
    }

    @Test("A missing shared folder fails with a clear message")
    func builderRejectsMissingShare() throws {
        let root = tempRoot()
        defer { try? FileManager.default.removeItem(at: root) }
        let library = VirtualMachineLibrary(root: root)
        var cfg = draft()
        cfg.sharedFolders = [IvSharedFolder(name: "gone", hostPath: "/nonexistent/vesper-test", readOnly: false)]
        let entry = try library.create(cfg)
        #expect(throws: VirtualMachineError.self) {
            _ = try VirtualMachineConfigurationBuilder.make(entry.config, paths: entry.paths, validate: false)
        }
    }

    @Test("ISO setup requires attached compatible media and recovers after replacement")
    func installerReadiness() {
        var config = draft()
        #expect(!VirtualMachineSettingsSheet.readyToInstall(config))
        config.installerAttached = true
        config.installerPath = "/tmp/debian-amd64.iso"
        #expect(!VirtualMachineSettingsSheet.readyToInstall(config))
        config.installerPath = "/tmp/debian-arm64.iso"
        #expect(VirtualMachineSettingsSheet.readyToInstall(config))
    }

    @Test("Local inventory reports cold suspension without opening a session or exposing paths")
    func inventory() throws {
        let root = tempRoot()
        defer { try? FileManager.default.removeItem(at: root) }
        let library = VirtualMachineLibrary(root: root)
        let entry = try library.create(draft())
        let path = VirtualMachineSession.suspendedPath(in: entry.paths)
        try Data().write(to: URL(fileURLWithPath: path))
        let snapshot = library.desktopInventory()
        let machines = try #require(snapshot["machines"] as? [[String: Any]])
        #expect(machines.first?["state"] as? String == "Suspended")
        #expect(machines.first?["id"] as? String == entry.id)
        #expect(library.existingSession(for: entry.id) == nil)
        let data = try JSONSerialization.data(withJSONObject: snapshot)
        #expect(!String(decoding: data, as: UTF8.self).contains(root.lastPathComponent))
    }
}
