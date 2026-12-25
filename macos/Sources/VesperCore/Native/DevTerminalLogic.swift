import Foundation
import VesperClient

/// Terminal rules shared by Desktop VM terminals.
public enum DevTerminalLogic {
    /// The terminal socket's state.
    public typealias Connection = EnTlTermConnection

    // MARK: Socket

    /// The `Origin` the socket must send: the runner only lets Vesper's own pages attach (it compares
    /// against WEB_URL/PUBLIC_URL as `scheme://host[:port]`), and the Mac app talks to that origin.
    public static func origin(of base: URL) -> String? {
        enTlTermOrigin(
            scheme: base.scheme,
            host: base.host(percentEncoded: false),
            port: base.port.map(Int64.init)
        )
    }
}

