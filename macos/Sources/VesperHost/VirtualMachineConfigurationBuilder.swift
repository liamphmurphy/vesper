import Foundation
import Virtualization
import VesperCore

/// Turns a persisted `IvMachineConfig` (Rust, `interactive_vm.rs`) into a
/// `VZVirtualMachineConfiguration` for a full UEFI guest.
///
/// Device choices:
/// - UEFI boot from an `VZEFIVariableStore` kept in the bundle, so installers
///   can write boot entries.
/// - Boot disk on virtio-blk for Linux and NVMe for everything else (Windows
///   has inbox NVMe drivers but no virtio-blk ones).
/// - The installer ISO as a USB mass-storage device on an xHCI controller, so
///   it can be ejected and re-inserted while the guest runs.
/// - virtio-gpu display, USB keyboard and absolute (screen-coordinate) pointer.
/// - NAT networking, virtio sound, a SPICE agent port for clipboard sharing,
///   and one virtiofs device (tag `vesper`) holding every shared folder.
enum VirtualMachineConfigurationBuilder {
    /// virtiofs tag the guest mounts: `mount -t virtiofs vesper /mnt/vesper`.
    static let sharedFolderTag = "vesper"

    struct Built {
        let configuration: VZVirtualMachineConfiguration
        /// The installer device when it was attached at boot (for later eject).
        let installerAttached: Bool
    }

    /// `validate: false` skips `VZVirtualMachineConfiguration.validate()`,
    /// which needs the virtualization entitlement (unit tests run unsigned).
    static func make(_ config: IvMachineConfig, paths: IvBundlePaths, validate: Bool = true) throws -> Built {
        let vz = VZVirtualMachineConfiguration()

        let platform = VZGenericPlatformConfiguration()
        platform.machineIdentifier = try machineIdentifier(at: paths.machineIdentifier)
        vz.platform = platform

        let boot = VZEFIBootLoader()
        boot.variableStore = VZEFIVariableStore(url: URL(fileURLWithPath: paths.efiVariables))
        vz.bootLoader = boot

        vz.cpuCount = Int(config.cpuCount)
        vz.memorySize = config.memoryMib * 1024 * 1024

        // Boot disk.
        let diskAttachment: VZDiskImageStorageDeviceAttachment
        do {
            diskAttachment = try VZDiskImageStorageDeviceAttachment(
                url: URL(fileURLWithPath: paths.disk),
                readOnly: false,
                cachingMode: .automatic,
                synchronizationMode: .full
            )
        } catch {
            throw VirtualMachineError.message("Couldn't open the VM's disk: \(error.localizedDescription)")
        }
        if config.guestOs == .linux {
            vz.storageDevices = [VZVirtioBlockDeviceConfiguration(attachment: diskAttachment)]
        } else {
            vz.storageDevices = [VZNVMExpressControllerDeviceConfiguration(attachment: diskAttachment)]
        }

        // Installer on a hot-pluggable USB controller (always present, so an
        // ISO can be inserted later even when none was attached at boot).
        let usb = VZXHCIControllerConfiguration()
        var installerAttached = false
        if config.installerAttached, let iso = config.installerPath {
            usb.usbDevices = [try installerDeviceConfiguration(path: iso)]
            installerAttached = true
        }
        vz.usbControllers = [usb]

        // Display and input.
        let graphics = VZVirtioGraphicsDeviceConfiguration()
        graphics.scanouts = [
            VZVirtioGraphicsScanoutConfiguration(
                widthInPixels: Int(config.displayWidth),
                heightInPixels: Int(config.displayHeight)
            ),
        ]
        vz.graphicsDevices = [graphics]
        vz.keyboards = [VZUSBKeyboardConfiguration()]
        vz.pointingDevices = [VZUSBScreenCoordinatePointingDeviceConfiguration()]

        // Network.
        if config.networkEnabled {
            let net = VZVirtioNetworkDeviceConfiguration()
            net.attachment = VZNATNetworkDeviceAttachment()
            if let mac = VZMACAddress(string: config.macAddress) {
                net.macAddress = mac
            }
            vz.networkDevices = [net]
        }

        // Audio.
        if config.audioOutput || config.microphoneInput {
            let sound = VZVirtioSoundDeviceConfiguration()
            var streams: [VZVirtioSoundDeviceStreamConfiguration] = []
            if config.audioOutput {
                let out = VZVirtioSoundDeviceOutputStreamConfiguration()
                out.sink = VZHostAudioOutputStreamSink()
                streams.append(out)
            }
            if config.microphoneInput {
                let input = VZVirtioSoundDeviceInputStreamConfiguration()
                input.source = VZHostAudioInputStreamSource()
                streams.append(input)
            }
            sound.streams = streams
            vz.audioDevices = [sound]
        }

        // Clipboard over the SPICE agent (spice-vdagent / SPICE guest tools).
        if config.clipboardSharing {
            let console = VZVirtioConsoleDeviceConfiguration()
            let port = VZVirtioConsolePortConfiguration()
            port.name = VZSpiceAgentPortAttachment.spiceAgentPortName
            let spice = VZSpiceAgentPortAttachment()
            spice.sharesClipboard = true
            port.attachment = spice
            console.ports[0] = port
            vz.consoleDevices = [console]
        }

        // Shared folders.
        if !config.sharedFolders.isEmpty {
            var dirs: [String: VZSharedDirectory] = [:]
            for folder in config.sharedFolders {
                var isDir: ObjCBool = false
                guard FileManager.default.fileExists(atPath: folder.hostPath, isDirectory: &isDir), isDir.boolValue else {
                    throw VirtualMachineError.message("Shared folder \"\(folder.name)\" doesn't exist: \(folder.hostPath)")
                }
                dirs[folder.name] = VZSharedDirectory(url: URL(fileURLWithPath: folder.hostPath), readOnly: folder.readOnly)
            }
            let fs = VZVirtioFileSystemDeviceConfiguration(tag: sharedFolderTag)
            fs.share = VZMultipleDirectoryShare(directories: dirs)
            vz.directorySharingDevices = [fs]
        }

        vz.entropyDevices = [VZVirtioEntropyDeviceConfiguration()]
        vz.memoryBalloonDevices = [VZVirtioTraditionalMemoryBalloonDeviceConfiguration()]

        do {
            if validate { try vz.validate() }
        } catch {
            throw VirtualMachineError.message("This VM's settings aren't valid: \(error.localizedDescription)")
        }
        return Built(configuration: vz, installerAttached: installerAttached)
    }

    /// USB mass-storage configuration for an installer image (read-only).
    static func installerDeviceConfiguration(path: String) throws -> VZUSBMassStorageDeviceConfiguration {
        guard FileManager.default.isReadableFile(atPath: path) else {
            throw VirtualMachineError.message("The installer image can't be read: \(path)")
        }
        do {
            let attachment = try VZDiskImageStorageDeviceAttachment(url: URL(fileURLWithPath: path), readOnly: true)
            return VZUSBMassStorageDeviceConfiguration(attachment: attachment)
        } catch {
            throw VirtualMachineError.message("Couldn't attach the installer: \(error.localizedDescription)")
        }
    }

    private static func machineIdentifier(at path: String) throws -> VZGenericMachineIdentifier {
        guard let data = FileManager.default.contents(atPath: path),
              let id = VZGenericMachineIdentifier(dataRepresentation: data)
        else {
            throw VirtualMachineError.message("The VM bundle is missing its machine identifier.")
        }
        return id
    }
}

enum VirtualMachineError: LocalizedError {
    case message(String)

    var errorDescription: String? {
        switch self {
        case .message(let text): text
        }
    }
}
