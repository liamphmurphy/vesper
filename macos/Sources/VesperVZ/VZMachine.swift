import Darwin
import Foundation
#if canImport(Virtualization)
import Virtualization
#endif

/// Handler invoked when a guest initiates a connection to a listened vsock port.
/// Returns `true` if accepted (having transferred/used `fd`), `false` to reject.
typealias AcceptedVsockHandler = @Sendable (_ port: UInt32, _ fd: Int32) -> Bool

/// Abstract handle for a single running VM (backed by `VZVirtualMachine` in
/// production and a lightweight fake in unit tests).
protocol ManagedVM: Sendable {
    var vmId: String { get }
    func dialVsock(port: UInt32) async throws -> Int32
    func setMemoryTarget(bytes: UInt64) async throws
    func consoleOutput() async -> String
    func pause() async throws
    func resume() async throws
    func stop() async throws
}

/// Factory creating managed VMs for the RPC server.
protocol VMFactory: Sendable {
    func startVM(params: StartParams, onAccept: @escaping AcceptedVsockHandler) async throws -> any ManagedVM
}

#if canImport(Virtualization)

/// `VZVirtioSocketListenerDelegate` forwarding accepted connections via a Sendable closure.
@available(macOS 13.0, *)
private final class SocketListenerDelegate: NSObject, VZVirtioSocketListenerDelegate, @unchecked Sendable {
    private let onConnection: @Sendable (VZVirtioSocketConnection) -> Bool

    init(onConnection: @escaping @Sendable (VZVirtioSocketConnection) -> Bool) {
        self.onConnection = onConnection
        super.init()
    }

    func listener(
        _ listener: VZVirtioSocketListener,
        shouldAcceptNewConnection connection: VZVirtioSocketConnection,
        from socketDevice: VZVirtioSocketDevice
    ) -> Bool {
        onConnection(connection)
    }
}

/// Real Apple `Virtualization.framework` VM factory matching
/// `server/internal/runner/microvm/driver_darwin.go`.
@available(macOS 13.0, *)
struct AppleVZFactory: VMFactory {
    func startVM(params: StartParams, onAccept: @escaping AcceptedVsockHandler) async throws -> any ManagedVM {
        if params.kernelPath.isEmpty && params.macos == nil {
            throw VesperVZError.invalidConfig("microvm: kernel_path is required")
        }
        if params.drives.isEmpty {
            throw VesperVZError.invalidConfig("microvm: at least one rootfs drive is required")
        }

        let cpus = max(1, Int(params.cpus))
        let mem = max(VesperVZConstants.minMemoryBytes, params.memoryBytes)

        let vmCfg: VZVirtualMachineConfiguration
        if let macBoot = params.macos {
            vmCfg = try Self.makeMacOSConfig(boot: macBoot, cpus: cpus, mem: mem)
        } else {
            vmCfg = try Self.makeLinuxConfig(params: params, cpus: cpus, mem: mem)
        }

        // Serial console pipes -> bounded ConsoleRing.
        let inPipe = Pipe()
        let outPipe = Pipe()
        let cleanupPipes = {
            try? inPipe.fileHandleForReading.close()
            try? inPipe.fileHandleForWriting.close()
            try? outPipe.fileHandleForReading.close()
            try? outPipe.fileHandleForWriting.close()
        }

        let serialAtt = VZFileHandleSerialPortAttachment(
            fileHandleForReading: inPipe.fileHandleForReading,
            fileHandleForWriting: outPipe.fileHandleForWriting
        )
        let serialCfg = VZVirtioConsoleDeviceSerialPortConfiguration()
        serialCfg.attachment = serialAtt
        vmCfg.serialPorts = [serialCfg]

        // Virtio-blk drives.
        var storage: [VZStorageDeviceConfiguration] = []
        storage.reserveCapacity(params.drives.count)
        for drv in params.drives {
            do {
                let att = try VZDiskImageStorageDeviceAttachment(
                    url: URL(fileURLWithPath: drv.path),
                    readOnly: drv.readOnly
                )
                storage.append(VZVirtioBlockDeviceConfiguration(attachment: att))
            } catch {
                cleanupPipes()
                throw VesperVZError.vmError("vz attach \(drv.path): \(error.localizedDescription)")
            }
        }
        vmCfg.storageDevices = storage

        // Optional virtiofs shared directories.
        if !params.shares.isEmpty {
            var shares: [VZDirectorySharingDeviceConfiguration] = []
            shares.reserveCapacity(params.shares.count)
            for s in params.shares {
                let sd = VZSharedDirectory(url: URL(fileURLWithPath: s.hostDir), readOnly: s.readOnly)
                let single = VZSingleDirectoryShare(directory: sd)
                let fsCfg = VZVirtioFileSystemDeviceConfiguration(tag: s.tag)
                fsCfg.share = single
                shares.append(fsCfg)
            }
            vmCfg.directorySharingDevices = shares
        }

        // AF_VSOCK device (zero virtio-net devices by design).
        vmCfg.socketDevices = [VZVirtioSocketDeviceConfiguration()]

        // macOS guests have no virtio balloon driver; their memory stays fixed.
        if params.macos == nil {
            vmCfg.memoryBalloonDevices = [VZVirtioTraditionalMemoryBalloonDeviceConfiguration()]
        }

        vmCfg.entropyDevices = [VZVirtioEntropyDeviceConfiguration()]

        do {
            try vmCfg.validate()
        } catch {
            cleanupPipes()
            throw VesperVZError.invalidConfig("vz config invalid: \(error.localizedDescription)")
        }

        let vmId = "vz-\(UUID().uuidString.lowercased())"
        let queue = DispatchQueue(label: "vesper.vz.\(vmId)")
        let machine = VZVirtualMachine(configuration: vmCfg, queue: queue)

        let ring = ConsoleRing()
        let outReader = outPipe.fileHandleForReading
        DispatchQueue.global(qos: .utility).async {
            while true {
                let chunk = outReader.availableData
                if chunk.isEmpty {
                    break
                }
                ring.write(chunk)
            }
        }

        let managed = AppleVZMachine(
            vmId: vmId,
            machine: machine,
            queue: queue,
            console: ring,
            pipes: [inPipe, outPipe]
        )

        let timeoutMs = params.bootTimeoutMs > 0
            ? params.bootTimeoutMs
            : VesperVZConstants.defaultBootTimeoutMs

        do {
            try await managed.startAndAwaitReady(
                listenPorts: params.listenPorts,
                bootTimeoutMs: timeoutMs,
                onAccept: onAccept
            )
            return managed
        } catch {
            try? await managed.stop()
            throw error
        }
    }

    private static func makeLinuxConfig(
        params: StartParams,
        cpus: Int,
        mem: UInt64
    ) throws -> VZVirtualMachineConfiguration {
        let cmdLine = params.commandLine.isEmpty
            ? VesperVZConstants.defaultKernelCmdLine
            : params.commandLine
        let bootLoader = VZLinuxBootLoader(kernelURL: URL(fileURLWithPath: params.kernelPath))
        bootLoader.commandLine = cmdLine

        let cfg = VZVirtualMachineConfiguration()
        cfg.bootLoader = bootLoader
        cfg.cpuCount = cpus
        cfg.memorySize = mem
        cfg.platform = VZGenericPlatformConfiguration()
        return cfg
    }

    private static func makeMacOSConfig(
        boot: MacOsBootWire,
        cpus: Int,
        mem: UInt64
    ) throws -> VZVirtualMachineConfiguration {
        guard let hwData = Data(base64Encoded: boot.hardwareModel),
              let hw = VZMacHardwareModel(dataRepresentation: hwData)
        else {
            throw VesperVZError.invalidConfig("vz mac hardware model: invalid base64 or representation")
        }
        guard hw.isSupported else {
            throw VesperVZError.unsupported("microvm: this Mac can't run the golden image's macOS hardware model")
        }
        let aux = VZMacAuxiliaryStorage(contentsOf: URL(fileURLWithPath: boot.auxStoragePath))
        let machineId = try loadOrCreateMachineID(path: boot.machineIdPath)

        let platform = VZMacPlatformConfiguration()
        platform.hardwareModel = hw
        platform.auxiliaryStorage = aux
        platform.machineIdentifier = machineId

        let cfg = VZVirtualMachineConfiguration()
        cfg.bootLoader = VZMacOSBootLoader()
        cfg.cpuCount = cpus
        cfg.memorySize = mem
        cfg.platform = platform

        let gfx = VZMacGraphicsDeviceConfiguration()
        gfx.displays = [VZMacGraphicsDisplayConfiguration(widthInPixels: 1280, heightInPixels: 800, pixelsPerInch: 80)]
        cfg.graphicsDevices = [gfx]
        return cfg
    }

    private static func loadOrCreateMachineID(path: String) throws -> VZMacMachineIdentifier {
        guard !path.isEmpty else {
            throw VesperVZError.invalidConfig("microvm: macos.machine_id_path is required")
        }
        let url = URL(fileURLWithPath: path)
        if FileManager.default.fileExists(atPath: path) {
            let data = try Data(contentsOf: url)
            guard let id = VZMacMachineIdentifier(dataRepresentation: data) else {
                throw VesperVZError.invalidConfig("vz mac machine identifier \(path): invalid representation")
            }
            return id
        }
        let id = VZMacMachineIdentifier()
        try id.dataRepresentation.write(to: url, options: .atomic)
        _ = chmod(path, 0o600)
        return id
    }
}

/// Manages one running `VZVirtualMachine`, serializing all VZ SDK calls onto
/// the machine's dedicated `DispatchQueue`.
@available(macOS 13.0, *)
private final class AppleVZMachine: ManagedVM, @unchecked Sendable {
    let vmId: String
    private let machine: VZVirtualMachine
    private let queue: DispatchQueue
    private let console: ConsoleRing
    private let pipes: [Pipe]

    // Guarded by `queue`.
    private var listeners: [(UInt32, VZVirtioSocketListener, SocketListenerDelegate)] = []
    private var paused = false
    private var stopped = false

    init(
        vmId: String,
        machine: VZVirtualMachine,
        queue: DispatchQueue,
        console: ConsoleRing,
        pipes: [Pipe]
    ) {
        self.vmId = vmId
        self.machine = machine
        self.queue = queue
        self.console = console
        self.pipes = pipes
    }

    func startAndAwaitReady(
        listenPorts: [UInt32],
        bootTimeoutMs: UInt64,
        onAccept: @escaping AcceptedVsockHandler
    ) async throws {
        let readySignal = ReadySignal()

        try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, any Error>) in
            queue.async { [self] in
                guard let sockDev = self.machine.socketDevices.first as? VZVirtioSocketDevice else {
                    cont.resume(throwing: VesperVZError.vmError("vz vm has no socket device"))
                    return
                }

                // Register PortReady listener first so the guest's ready signal is never missed.
                let readyDelegate = SocketListenerDelegate { conn in
                    withExtendedLifetime(conn) {
                        readySignal.signal()
                    }
                    return true
                }
                let readyListener = VZVirtioSocketListener()
                readyListener.delegate = readyDelegate
                sockDev.setSocketListener(readyListener, forPort: VesperVZConstants.portReady)
                self.listeners.append((VesperVZConstants.portReady, readyListener, readyDelegate))

                // Register every host-bound vsock port (egress DNS/TCP, Docker, playgrounds).
                for port in Set(listenPorts) where port != VesperVZConstants.portReady {
                    let delegate = SocketListenerDelegate { conn in
                        withExtendedLifetime(conn) {
                            let fd = conn.fileDescriptor
                            guard fd >= 0 else { return false }
                            return onAccept(port, fd)
                        }
                    }
                    let listener = VZVirtioSocketListener()
                    listener.delegate = delegate
                    sockDev.setSocketListener(listener, forPort: port)
                    self.listeners.append((port, listener, delegate))
                }

                self.machine.start { result in
                    switch result {
                    case .success:
                        cont.resume()
                    case let .failure(err):
                        let output = self.console.string()
                        cont.resume(throwing: VesperVZError.vmError("vz start (console=\(output)): \(err.localizedDescription)"))
                    }
                }
            }
        }

        // Wait briefly for guest PortReady notification (matching driver_darwin.go's 1.5s cap).
        let waitMs = min(bootTimeoutMs, VesperVZConstants.readyWaitCapMs)
        _ = await readySignal.wait(timeoutMs: waitMs)
    }

    func dialVsock(port: UInt32) async throws -> Int32 {
        try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Int32, any Error>) in
            queue.async { [self] in
                if self.stopped {
                    cont.resume(throwing: VesperVZError.vmError("microvm: vm \(self.vmId) is stopped"))
                    return
                }
                guard let sockDev = self.machine.socketDevices.first as? VZVirtioSocketDevice else {
                    cont.resume(throwing: VesperVZError.vmError("vz vm has no socket device"))
                    return
                }
                sockDev.connect(toPort: port) { result in
                    switch result {
                    case let .success(conn):
                        // Duplicate the FD while `conn` is alive so the caller owns
                        // a clean descriptor independent of `conn`'s ARC lifetime.
                        let dupFd = withExtendedLifetime(conn) { () -> Int32 in
                            let raw = conn.fileDescriptor
                            guard raw >= 0 else { return -1 }
                            return dup(raw)
                        }
                        if dupFd < 0 {
                            cont.resume(throwing: VesperVZError.syscallFailed("dup(vsock)", errno))
                        } else {
                            UnixSocketFD.setCloExec(dupFd)
                            UnixSocketFD.setNoSigPipe(dupFd)
                            cont.resume(returning: dupFd)
                        }
                    case let .failure(err):
                        cont.resume(throwing: VesperVZError.vmError("vz connect port \(port): \(err.localizedDescription)"))
                    }
                }
            }
        }
    }

    func setMemoryTarget(bytes: UInt64) async throws {
        try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, any Error>) in
            queue.async { [self] in
                guard let balloon = self.machine.memoryBalloonDevices.first as? VZVirtioTraditionalMemoryBalloonDevice else {
                    cont.resume(throwing: VesperVZError.unsupported("microvm: no memory balloon device"))
                    return
                }
                balloon.targetVirtualMachineMemorySize = bytes
                cont.resume()
            }
        }
    }

    func consoleOutput() async -> String {
        console.string()
    }

    func pause() async throws {
        try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, any Error>) in
            queue.async { [self] in
                if self.stopped || self.paused || !self.machine.canPause {
                    cont.resume()
                    return
                }
                self.machine.pause { result in
                    switch result {
                    case .success:
                        self.paused = true
                        cont.resume()
                    case let .failure(err):
                        cont.resume(throwing: VesperVZError.vmError("vz pause: \(err.localizedDescription)"))
                    }
                }
            }
        }
    }

    func resume() async throws {
        try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, any Error>) in
            queue.async { [self] in
                if self.stopped {
                    cont.resume(throwing: VesperVZError.vmError("microvm: cannot resume stopped VM"))
                    return
                }
                if !self.paused {
                    cont.resume()
                    return
                }
                if self.machine.canResume {
                    self.machine.resume { result in
                        switch result {
                        case .success:
                            self.paused = false
                            cont.resume()
                        case let .failure(err):
                            cont.resume(throwing: VesperVZError.vmError("vz resume: \(err.localizedDescription)"))
                        }
                    }
                } else if self.machine.state == .running {
                    self.paused = false
                    cont.resume()
                } else {
                    cont.resume(throwing: VesperVZError.vmError("microvm: cannot resume VM in state \(self.machine.state.rawValue)"))
                }
            }
        }
    }

    func stop() async throws {
        try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, any Error>) in
            queue.async { [self] in
                if self.stopped {
                    cont.resume()
                    return
                }
                self.stopped = true
                self.paused = false

                let cleanup = {
                    if let sockDev = self.machine.socketDevices.first as? VZVirtioSocketDevice {
                        for (port, _, _) in self.listeners {
                            sockDev.removeSocketListener(forPort: port)
                        }
                    }
                    self.listeners.removeAll()
                    for p in self.pipes {
                        try? p.fileHandleForReading.close()
                        try? p.fileHandleForWriting.close()
                    }
                }

                if self.machine.canStop {
                    self.machine.stop { err in
                        cleanup()
                        if let err, !err.localizedDescription.lowercased().contains("stopped") {
                            cont.resume(throwing: VesperVZError.vmError("vz stop: \(err.localizedDescription)"))
                        } else {
                            cont.resume()
                        }
                    }
                } else {
                    cleanup()
                    cont.resume()
                }
            }
        }
    }
}

/// One-shot async signal for `PORT_READY` notification with bounded wait.
private final class ReadySignal: @unchecked Sendable {
    private let lock = NSLock()
    private var signaled = false
    private var continuation: CheckedContinuation<Bool, Never>?

    func signal() {
        lock.lock()
        if signaled {
            lock.unlock()
            return
        }
        signaled = true
        let cont = continuation
        continuation = nil
        lock.unlock()
        cont?.resume(returning: true)
    }

    func wait(timeoutMs: UInt64) async -> Bool {
        let alreadySignaled: Bool = {
            lock.lock()
            defer { lock.unlock() }
            return signaled
        }()
        if alreadySignaled {
            return true
        }
        return await withCheckedContinuation { cont in
            lock.lock()
            if signaled {
                lock.unlock()
                cont.resume(returning: true)
                return
            }
            continuation = cont
            lock.unlock()

            DispatchQueue.global().asyncAfter(deadline: .now() + .milliseconds(Int(min(timeoutMs, 60_000)))) { [weak self] in
                guard let self else { return }
                self.lock.lock()
                let pending = self.continuation
                self.continuation = nil
                self.lock.unlock()
                pending?.resume(returning: false)
            }
        }
    }
}

#endif
