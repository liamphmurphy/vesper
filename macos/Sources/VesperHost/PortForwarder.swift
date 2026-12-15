import Foundation
import Network

/// Forwards TCP from `127.0.0.1:<hostPort>` on the Mac to a guest on the
/// Virtualization.framework NAT network. The NAT already makes the guest's
/// address reachable from the Mac; forwarding gives it a stable localhost
/// port that survives DHCP address changes (the session restarts forwarders
/// when the guest's address changes).
///
/// All state lives on one serial queue, which is what makes the
/// `@unchecked Sendable` sound.
final class PortForwarder: @unchecked Sendable {
    let hostPort: UInt16
    let guestHost: String
    let guestPort: UInt16

    private let queue: DispatchQueue
    private var listener: NWListener?
    private var pipes: [ObjectIdentifier: Pipe] = [:]

    init(hostPort: UInt16, guestHost: String, guestPort: UInt16) {
        self.hostPort = hostPort
        self.guestHost = guestHost
        self.guestPort = guestPort
        queue = DispatchQueue(label: "vesper.vm.forward.\(hostPort)")
    }

    /// Binds the loopback listener. Throws when the port can't be bound.
    func start() throws {
        guard let port = NWEndpoint.Port(rawValue: hostPort),
              let guestEndpointPort = NWEndpoint.Port(rawValue: guestPort)
        else { throw VirtualMachineError.message("Invalid port") }
        let params = NWParameters.tcp
        params.allowLocalEndpointReuse = true
        params.requiredLocalEndpoint = .hostPort(host: .ipv4(.loopback), port: port)
        let listener = try NWListener(using: params)
        let guest = NWEndpoint.hostPort(host: NWEndpoint.Host(guestHost), port: guestEndpointPort)
        listener.newConnectionHandler = { [weak self] inbound in
            self?.accept(inbound, guest: guest)
        }
        listener.stateUpdateHandler = { [weak self] state in
            if case .failed = state { self?.stop() }
        }
        self.listener = listener
        listener.start(queue: queue)
    }

    func stop() {
        queue.async { [self] in
            listener?.cancel()
            listener = nil
            for pipe in pipes.values { pipe.close() }
            pipes.removeAll()
        }
    }

    private func accept(_ inbound: NWConnection, guest: NWEndpoint) {
        let outbound = NWConnection(to: guest, using: .tcp)
        let pipe = Pipe(a: inbound, b: outbound)
        let key = ObjectIdentifier(pipe)
        pipes[key] = pipe
        pipe.onClose = { [weak self] in self?.pipes[key] = nil }
        pipe.start(on: queue)
    }

    /// Two connections copying bytes into each other until either side ends.
    /// Only touched on the forwarder's serial queue.
    private final class Pipe: @unchecked Sendable {
        let a: NWConnection
        let b: NWConnection
        var onClose: (() -> Void)?
        private var closed = false

        init(a: NWConnection, b: NWConnection) {
            self.a = a
            self.b = b
        }

        func start(on queue: DispatchQueue) {
            for conn in [a, b] {
                conn.stateUpdateHandler = { [weak self] state in
                    switch state {
                    case .failed, .cancelled: self?.close()
                    default: break
                    }
                }
                conn.start(queue: queue)
            }
            copy(from: a, to: b)
            copy(from: b, to: a)
        }

        func close() {
            guard !closed else { return }
            closed = true
            a.cancel()
            b.cancel()
            onClose?()
            onClose = nil
        }

        private func copy(from src: NWConnection, to dst: NWConnection) {
            src.receive(minimumIncompleteLength: 1, maximumLength: 64 * 1024) { [weak self] data, _, isComplete, error in
                guard let self, !self.closed else { return }
                if let data, !data.isEmpty {
                    dst.send(content: data, completion: .contentProcessed { [weak self] sendError in
                        guard let self else { return }
                        if sendError != nil {
                            self.close()
                        } else if isComplete {
                            self.close()
                        } else {
                            self.copy(from: src, to: dst)
                        }
                    })
                } else if isComplete || error != nil {
                    self.close()
                } else {
                    self.copy(from: src, to: dst)
                }
            }
        }
    }
}
