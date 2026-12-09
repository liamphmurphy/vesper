import Darwin
import Foundation

/// Serializes writes (with optional `SCM_RIGHTS` FD) onto one client control socket.
final class ControlSocketWriter: @unchecked Sendable {
    private let lock = NSLock()
    private let sock: Int32
    private var closed = false

    init(sock: Int32) {
        self.sock = sock
    }

    func sendResponse(_ resp: RpcResponse, fd: Int32? = nil) throws {
        var data = try JSONEncoder().encode(resp)
        data.append(0x0A) // '\n'
        try writeLocked(data: data, fd: fd)
    }

    func sendEvent(_ event: RpcEvent, fd: Int32? = nil) throws {
        var data = try JSONEncoder().encode(event)
        data.append(0x0A) // '\n'
        try writeLocked(data: data, fd: fd)
    }

    func markClosed() {
        lock.lock()
        closed = true
        lock.unlock()
    }

    private func writeLocked(data: Data, fd: Int32?) throws {
        lock.lock()
        defer { lock.unlock() }
        guard !closed else {
            throw VesperVZError.syscallFailed("write", EPIPE)
        }
        if let fd {
            try UnixSocketFD.sendWithFD(sock: sock, data: data, fdToSend: fd)
        } else {
            try UnixSocketFD.writeAll(sock: sock, data: data)
        }
    }
}

/// Thread-safe registry of active VMs owned by the `vesper-vz` server.
actor VMRegistry {
    private var vms: [String: any ManagedVM] = [:]

    func insert(_ vm: any ManagedVM) {
        vms[vm.vmId] = vm
    }

    func get(_ id: String) -> (any ManagedVM)? {
        vms[id]
    }

    func remove(_ id: String) -> (any ManagedVM)? {
        vms.removeValue(forKey: id)
    }

    func drainAll() -> [any ManagedVM] {
        let all = Array(vms.values)
        vms.removeAll()
        return all
    }
}

/// Unix-socket JSON-RPC control server implementing the `vesper-vz` protocol.
final class VesperVZServer: @unchecked Sendable {
    private let socketPath: String
    private let listenFD: Int32
    private let factory: any VMFactory
    private let registry = VMRegistry()
    private let stateLock = NSLock()
    private var stopped = false

    init(socketPath: String, factory: any VMFactory) throws {
        self.socketPath = socketPath
        self.factory = factory
        self.listenFD = try UnixSocketFD.listenUnix(at: socketPath)
    }

    /// Accepts client connections until `stop()` closes the listening socket.
    func run() async {
        await withTaskGroup(of: Void.self) { group in
            while true {
                let clientFD: Int32 = await withCheckedContinuation { cont in
                    DispatchQueue.global(qos: .userInitiated).async { [listenFD] in
                        while true {
                            let fd = Darwin.accept(listenFD, nil, nil)
                            if fd >= 0 {
                                UnixSocketFD.setCloExec(fd)
                                UnixSocketFD.setNoSigPipe(fd)
                                cont.resume(returning: fd)
                                return
                            }
                            if errno == EINTR {
                                continue
                            }
                            cont.resume(returning: -1)
                            return
                        }
                    }
                }
                if clientFD < 0 {
                    break
                }
                group.addTask { [self] in
                    await self.handleConnection(sock: clientFD)
                }
            }
            await group.waitForAll()
        }
    }

    /// Stops accepting new connections, stops all running VMs, and removes the socket file.
    func stop() async {
        let shouldStop: Bool = {
            stateLock.lock()
            defer { stateLock.unlock() }
            if stopped { return false }
            stopped = true
            return true
        }()
        guard shouldStop else { return }

        _ = Darwin.shutdown(listenFD, SHUT_RDWR)
        _ = Darwin.close(listenFD)
        _ = Darwin.unlink(socketPath)

        let active = await registry.drainAll()
        for vm in active {
            try? await vm.stop()
        }
    }

    private func handleConnection(sock: Int32) async {
        let writer = ControlSocketWriter(sock: sock)
        var ownedVmIds: [String] = []
        defer {
            writer.markClosed()
            _ = Darwin.close(sock)
        }

        var buffer = Data()
        while true {
            let chunk: Data
            do {
                let (data, extraFDs) = try await withCheckedThrowingContinuation { (cont: CheckedContinuation<(Data, [Int32]), any Error>) in
                    DispatchQueue.global(qos: .userInitiated).async {
                        do {
                            let res = try UnixSocketFD.recvWithFDs(sock: sock, maxBytes: 4096)
                            cont.resume(returning: res)
                        } catch {
                            cont.resume(throwing: error)
                        }
                    }
                }
                for fd in extraFDs {
                    _ = Darwin.close(fd)
                }
                chunk = data
            } catch {
                break
            }
            if chunk.isEmpty {
                break
            }
            buffer.append(chunk)

            while let newlineIdx = buffer.firstIndex(of: 0x0A) {
                let line = Data(buffer[buffer.startIndex..<newlineIdx])
                buffer.removeSubrange(buffer.startIndex...newlineIdx)
                if line.isEmpty {
                    continue
                }
                await dispatchLine(line, writer: writer, ownedVmIds: &ownedVmIds)
            }
        }

        // Clean up any VMs owned by a dropped control connection that were never stopped.
        for vmId in ownedVmIds {
            if let vm = await registry.remove(vmId) {
                try? await vm.stop()
            }
        }
    }

    private func dispatchLine(
        _ line: Data,
        writer: ControlSocketWriter,
        ownedVmIds: inout [String]
    ) async {
        let req: RpcRequest
        do {
            req = try JSONDecoder().decode(RpcRequest.self, from: line)
        } catch {
            try? writer.sendResponse(.err(id: 0, message: "invalid json request: \(error.localizedDescription)"))
            return
        }

        do {
            switch req.method {
            case "start":
                let params = try decodeParams(StartParams.self, from: req.params)
                let vmIdBox = VmIdBox()
                let onAccept: AcceptedVsockHandler = { port, fd in
                    let event = RpcEvent(
                        event: VesperVZConstants.eventVsockAccept,
                        vmId: vmIdBox.get(),
                        port: port,
                        hasFd: true
                    )
                    do {
                        try writer.sendEvent(event, fd: fd)
                        return true
                    } catch {
                        return false
                    }
                }
                let vm = try await factory.startVM(params: params, onAccept: onAccept)
                vmIdBox.set(vm.vmId)
                await registry.insert(vm)
                ownedVmIds.append(vm.vmId)
                let result = try JSONValue.fromEncodable(StartResult(vmId: vm.vmId))
                try writer.sendResponse(.ok(id: req.id, result: result))

            case "dial_vsock":
                let params = try decodeParams(DialVsockParams.self, from: req.params)
                guard let vm = await registry.get(params.vmId) else {
                    throw VesperVZError.vmNotFound(params.vmId)
                }
                let fd = try await vm.dialVsock(port: params.port)
                defer { _ = Darwin.close(fd) }
                try writer.sendResponse(.ok(id: req.id, result: .null, hasFd: true), fd: fd)

            case "set_memory_target":
                let params = try decodeParams(SetMemoryTargetParams.self, from: req.params)
                guard let vm = await registry.get(params.vmId) else {
                    throw VesperVZError.vmNotFound(params.vmId)
                }
                try await vm.setMemoryTarget(bytes: params.bytes)
                try writer.sendResponse(.ok(id: req.id))

            case "console_output":
                let params = try decodeParams(VmIdParams.self, from: req.params)
                guard let vm = await registry.get(params.vmId) else {
                    throw VesperVZError.vmNotFound(params.vmId)
                }
                let output = await vm.consoleOutput()
                let result = try JSONValue.fromEncodable(ConsoleOutputResult(output: output))
                try writer.sendResponse(.ok(id: req.id, result: result))

            case "pause":
                let params = try decodeParams(VmIdParams.self, from: req.params)
                guard let vm = await registry.get(params.vmId) else {
                    throw VesperVZError.vmNotFound(params.vmId)
                }
                try await vm.pause()
                try writer.sendResponse(.ok(id: req.id))

            case "resume":
                let params = try decodeParams(VmIdParams.self, from: req.params)
                guard let vm = await registry.get(params.vmId) else {
                    throw VesperVZError.vmNotFound(params.vmId)
                }
                try await vm.resume()
                try writer.sendResponse(.ok(id: req.id))

            case "stop":
                let params = try decodeParams(VmIdParams.self, from: req.params)
                guard let vm = await registry.remove(params.vmId) else {
                    throw VesperVZError.vmNotFound(params.vmId)
                }
                ownedVmIds.removeAll { $0 == params.vmId }
                try await vm.stop()
                try writer.sendResponse(.ok(id: req.id))

            default:
                throw VesperVZError.invalidArgument("unknown method: \(req.method)")
            }
        } catch {
            try? writer.sendResponse(.err(id: req.id, message: "\(error)"))
        }
    }

    private func decodeParams<T: Decodable>(_ type: T.Type, from raw: JSONValue?) throws -> T {
        guard let raw else {
            throw VesperVZError.invalidArgument("missing params")
        }
        return try raw.decodeAs(type)
    }
}

private final class VmIdBox: @unchecked Sendable {
    private let lock = NSLock()
    private var value = ""

    func set(_ id: String) {
        lock.lock()
        value = id
        lock.unlock()
    }

    func get() -> String {
        lock.lock()
        defer { lock.unlock() }
        return value
    }
}
