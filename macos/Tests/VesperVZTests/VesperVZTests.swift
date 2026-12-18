import Darwin
import Foundation
import Testing
@testable import VesperVZ

// MARK: - Fake VM for entitlement-free protocol tests

private final class FakeManagedVM: ManagedVM, @unchecked Sendable {
    let vmId: String
    private let lock = NSLock()
    private var lastMemoryTarget: UInt64 = 0
    private var paused = false
    private var stopped = false
    private let consoleText: String
    private let onAccept: AcceptedVsockHandler
    private var peerFDs: [Int32] = []

    init(vmId: String, consoleText: String = "booted ok\n", onAccept: @escaping AcceptedVsockHandler) {
        self.vmId = vmId
        self.consoleText = consoleText
        self.onAccept = onAccept
    }

    func memoryTarget() -> UInt64 {
        lock.lock()
        defer { lock.unlock() }
        return lastMemoryTarget
    }

    func isPaused() -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return paused
    }

    func isStopped() -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return stopped
    }

    func emitInboundConnection(port: UInt32, greeting: Data) throws -> Int32 {
        let (hostEnd, guestEnd) = try UnixSocketFD.makePair()
        defer { _ = Darwin.close(hostEnd) }
        try UnixSocketFD.writeAll(sock: guestEnd, data: greeting)
        let accepted = onAccept(port, hostEnd)
        #expect(accepted)
        return guestEnd
    }

    func dialVsock(port: UInt32) async throws -> Int32 {
        let (hostEnd, guestEnd) = try UnixSocketFD.makePair()
        // Echo one chunk on the guest side so the client can verify real FD data flow.
        DispatchQueue.global().async {
            var buf = [UInt8](repeating: 0, count: 64)
            let n = Darwin.read(guestEnd, &buf, buf.count)
            if n > 0 {
                let prefix = Data("port-\(port):".utf8)
                var reply = prefix
                reply.append(contentsOf: buf[0..<n])
                try? UnixSocketFD.writeAll(sock: guestEnd, data: reply)
            }
            _ = Darwin.close(guestEnd)
        }
        return hostEnd
    }

    func setMemoryTarget(bytes: UInt64) async throws {
        lock.withLock { lastMemoryTarget = bytes }
    }

    func consoleOutput() async -> String {
        consoleText
    }

    func pause() async throws {
        lock.withLock { paused = true }
    }

    func resume() async throws {
        lock.withLock { paused = false }
    }

    func stop() async throws {
        let fds: [Int32] = lock.withLock {
            stopped = true
            let existing = peerFDs
            peerFDs.removeAll()
            return existing
        }
        for fd in fds {
            _ = Darwin.close(fd)
        }
    }
}

private final class FakeVMFactory: VMFactory, @unchecked Sendable {
    private let lock = NSLock()
    private var lastVM: FakeManagedVM?
    private var lastParams: StartParams?

    func latestVM() -> FakeManagedVM? {
        lock.withLock { lastVM }
    }

    func latestParams() -> StartParams? {
        lock.withLock { lastParams }
    }

    func startVM(params: StartParams, onAccept: @escaping AcceptedVsockHandler) async throws -> any ManagedVM {
        let vm = FakeManagedVM(vmId: "vm-fake-1", onAccept: onAccept)
        lock.withLock {
            lastVM = vm
            lastParams = params
        }
        return vm
    }
}

// MARK: - Tests

@Suite("VesperVZ unit and protocol tests")
struct VesperVZTests {
    @Test("CLIOptions parses --socket, env fallback, and --help")
    func parseCLIOptions() throws {
        let fromFlag = try CLIOptions.parse(["--socket", "/tmp/vz.sock"], env: [:])
        #expect(fromFlag.socketPath == "/tmp/vz.sock")
        #expect(!fromFlag.showHelp)

        let fromEnv = try CLIOptions.parse([], env: ["VESPER_VZ_SOCKET": "/tmp/env.sock"])
        #expect(fromEnv.socketPath == "/tmp/env.sock")

        let help = try CLIOptions.parse(["--help"], env: [:])
        #expect(help.showHelp)

        #expect(throws: VesperVZError.self) {
            _ = try CLIOptions.parse([], env: [:])
        }
        #expect(throws: VesperVZError.self) {
            _ = try CLIOptions.parse(["--unknown"], env: [:])
        }
    }

    @Test("ConsoleRing retains trailing bytes up to its capacity")
    func consoleRingBounds() {
        let ring = ConsoleRing(maxBytes: 8)
        ring.write(Data("abcd".utf8))
        #expect(ring.string() == "abcd")
        ring.write(Data("efghij".utf8))
        #expect(ring.string() == "cdefghij")
        ring.write(Data("0123456789".utf8))
        #expect(ring.string() == "23456789")
    }

    @Test("StartParams decodes Rust vz_client snake_case JSON")
    func decodesRustStartParams() throws {
        let raw = """
        {
          "kernel_path": "/tmp/vmlinux",
          "command_line": "console=hvc0",
          "cpus": 4,
          "memory_bytes": 1073741824,
          "drives": [{"path": "/tmp/root.erofs", "read_only": true}],
          "shares": [{"tag": "cache", "host_dir": "/tmp/cache", "read_only": false}],
          "listen_ports": [1025, 1026],
          "boot_timeout_ms": 15000
        }
        """
        let p = try JSONDecoder().decode(StartParams.self, from: Data(raw.utf8))
        #expect(p.kernelPath == "/tmp/vmlinux")
        #expect(p.commandLine == "console=hvc0")
        #expect(p.cpus == 4)
        #expect(p.memoryBytes == 1_073_741_824)
        #expect(p.drives == [DriveSpecWire(path: "/tmp/root.erofs", readOnly: true)])
        #expect(p.shares == [VirtioFsSpecWire(tag: "cache", hostDir: "/tmp/cache", readOnly: false)])
        #expect(p.listenPorts == [1025, 1026])
        #expect(p.bootTimeoutMs == 15_000)
    }

    @Test("SCM_RIGHTS sendWithFD and recvWithFDs transfer working socket descriptors")
    func scmRightsRoundtrip() throws {
        let (ctrlA, ctrlB) = try UnixSocketFD.makePair()
        let (dataA, dataB) = try UnixSocketFD.makePair()
        defer {
            _ = Darwin.close(ctrlA)
            _ = Darwin.close(ctrlB)
            _ = Darwin.close(dataA)
            _ = Darwin.close(dataB)
        }

        try UnixSocketFD.sendWithFD(sock: ctrlA, data: Data("ok\n".utf8), fdToSend: dataA)
        let (payload, fds) = try UnixSocketFD.recvWithFDs(sock: ctrlB, maxBytes: 64)
        #expect(payload == Data("ok\n".utf8))
        #expect(fds.count == 1)
        let passedFD = fds[0]
        defer { _ = Darwin.close(passedFD) }

        try UnixSocketFD.writeAll(sock: passedFD, data: Data("ping-vz".utf8))
        var out = [UInt8](repeating: 0, count: 7)
        let n = Darwin.read(dataB, &out, out.count)
        #expect(n == 7)
        #expect(Data(out) == Data("ping-vz".utf8))
    }

    @Test("VesperVZServer handles full lifecycle, dial_vsock SCM_RIGHTS, and inbound vsock_accept events")
    func serverLifecycleAndEvents() async throws {
        // macOS sockaddr_un.sun_path is capped at 103 bytes; FileManager.temporaryDirectory
        // under /var/folders/... plus a full UUID exceeds that limit on GitHub Actions runners.
        let dir = URL(fileURLWithPath: "/tmp", isDirectory: true)
            .appendingPathComponent("vz-\(UUID().uuidString.prefix(8))", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let sockPath = dir.appendingPathComponent("vz.sock").path

        let factory = FakeVMFactory()
        let server = try VesperVZServer(socketPath: sockPath, factory: factory)
        let serverTask = Task { await server.run() }

        let clientFD = try UnixSocketFD.connectUnix(to: sockPath)
        defer { _ = Darwin.close(clientFD) }

        func sendRPC(_ req: RpcRequest) throws {
            var line = try JSONEncoder().encode(req)
            line.append(0x0A)
            try UnixSocketFD.writeAll(sock: clientFD, data: line)
        }

        func recvLine() throws -> (Data, [Int32]) {
            let (data, fds) = try UnixSocketFD.recvWithFDs(sock: clientFD, maxBytes: 4096)
            return (data, fds)
        }

        // 1. start
        let startParams = StartParams(
            kernelPath: "/tmp/vmlinux",
            cpus: 2,
            memoryBytes: 512 << 20,
            drives: [DriveSpecWire(path: "/tmp/root.erofs", readOnly: true)],
            listenPorts: [1025, 1026]
        )
        try sendRPC(RpcRequest(id: 1, method: "start", params: try JSONValue.fromEncodable(startParams)))
        let (startRaw, _) = try recvLine()
        let startResp = try JSONDecoder().decode(RpcResponse.self, from: startRaw)
        #expect(startResp.id == 1)
        #expect(startResp.error == nil)
        let startRes = try #require(startResp.result).decodeAs(StartResult.self)
        #expect(startRes.vmId == "vm-fake-1")

        // 2. set_memory_target
        try sendRPC(RpcRequest(
            id: 2,
            method: "set_memory_target",
            params: try JSONValue.fromEncodable(SetMemoryTargetParams(vmId: "vm-fake-1", bytes: 384 << 20))
        ))
        let (memRaw, _) = try recvLine()
        let memResp = try JSONDecoder().decode(RpcResponse.self, from: memRaw)
        #expect(memResp.id == 2 && memResp.error == nil)
        #expect(factory.latestVM()?.memoryTarget() == 384 << 20)

        // 3. pause / resume / console_output
        for (id, method) in [(UInt64(3), "pause"), (4, "resume"), (5, "console_output")] {
            try sendRPC(RpcRequest(
                id: id,
                method: method,
                params: try JSONValue.fromEncodable(VmIdParams(vmId: "vm-fake-1"))
            ))
            let (raw, _) = try recvLine()
            let resp = try JSONDecoder().decode(RpcResponse.self, from: raw)
            #expect(resp.id == id && resp.error == nil)
            if method == "console_output" {
                let console = try #require(resp.result).decodeAs(ConsoleOutputResult.self)
                #expect(console.output == "booted ok\n")
            }
        }

        // 4. dial_vsock returns a live SCM_RIGHTS FD
        try sendRPC(RpcRequest(
            id: 6,
            method: "dial_vsock",
            params: try JSONValue.fromEncodable(DialVsockParams(vmId: "vm-fake-1", port: 1024))
        ))
        let (dialRaw, dialFDs) = try recvLine()
        let dialResp = try JSONDecoder().decode(RpcResponse.self, from: dialRaw)
        #expect(dialResp.id == 6 && dialResp.error == nil && dialResp.hasFd == true)
        #expect(dialFDs.count == 1)
        let vsockFD = dialFDs[0]
        defer { _ = Darwin.close(vsockFD) }
        try UnixSocketFD.writeAll(sock: vsockFD, data: Data("hi".utf8))
        var echo = [UInt8](repeating: 0, count: 12)
        let echoN = Darwin.read(vsockFD, &echo, echo.count)
        #expect(echoN == 12)
        #expect(Data(echo.prefix(max(0, echoN))) == Data("port-1024:hi".utf8))

        // 5. Inbound guest vsock_accept event pushes an SCM_RIGHTS FD to the host
        let latestVM = try #require(factory.latestVM())
        let guestPeer = try latestVM.emitInboundConnection(port: 1026, greeting: Data("dns-q".utf8))
        defer { _ = Darwin.close(guestPeer) }
        let (evRaw, evFDs) = try recvLine()
        let ev = try JSONDecoder().decode(RpcEvent.self, from: evRaw)
        #expect(ev.event == VesperVZConstants.eventVsockAccept)
        #expect(ev.vmId == "vm-fake-1")
        #expect(ev.port == 1026)
        #expect(ev.hasFd == true)
        #expect(evFDs.count == 1)
        let hostAcceptedFD = evFDs[0]
        defer { _ = Darwin.close(hostAcceptedFD) }
        var dnsBuf = [UInt8](repeating: 0, count: 5)
        let dnsN = Darwin.read(hostAcceptedFD, &dnsBuf, dnsBuf.count)
        #expect(dnsN == 5)
        #expect(Data(dnsBuf.prefix(max(0, dnsN))) == Data("dns-q".utf8))

        // 6. stop
        try sendRPC(RpcRequest(
            id: 7,
            method: "stop",
            params: try JSONValue.fromEncodable(VmIdParams(vmId: "vm-fake-1"))
        ))
        let (stopRaw, _) = try recvLine()
        let stopResp = try JSONDecoder().decode(RpcResponse.self, from: stopRaw)
        #expect(stopResp.id == 7 && stopResp.error == nil)
        #expect(factory.latestVM()?.isStopped() == true)

        await server.stop()
        await serverTask.value
    }
}
