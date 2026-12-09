import Darwin
import Foundation

struct CLIOptions: Equatable, Sendable {
    var socketPath: String = ""
    var showHelp: Bool = false

    static let usage = """
    Usage: vesper-vz --socket <path>

    macOS Apple Virtualization.framework helper for the Rust Vesper runner.
    Listens on a Unix domain socket speaking newline-delimited JSON-RPC with
    SCM_RIGHTS file-descriptor passing for AF_VSOCK streams.

    Options:
      --socket <path>   Unix socket path to bind (or set VESPER_VZ_SOCKET)
      -h, --help        Show this help message
    """

    static func parse(_ args: [String], env: [String: String] = ProcessInfo.processInfo.environment) throws -> CLIOptions {
        var opts = CLIOptions()
        opts.socketPath = env["VESPER_VZ_SOCKET"] ?? ""
        var i = 0
        while i < args.count {
            let arg = args[i]
            switch arg {
            case "-h", "--help":
                opts.showHelp = true
                return opts
            case "--socket":
                i += 1
                guard i < args.count, !args[i].isEmpty else {
                    throw VesperVZError.invalidArgument("--socket requires a non-empty path")
                }
                opts.socketPath = args[i]
            default:
                throw VesperVZError.invalidArgument("unknown argument: \(arg)")
            }
            i += 1
        }
        if !opts.showHelp && opts.socketPath.isEmpty {
            throw VesperVZError.invalidArgument("--socket <path> (or VESPER_VZ_SOCKET) is required")
        }
        return opts
    }
}

@main
struct VesperVZCLI {
    static func main() async {
        // Closed control sockets must yield EPIPE rather than terminating the helper.
        signal(SIGPIPE, SIG_IGN)

        let opts: CLIOptions
        do {
            opts = try CLIOptions.parse(Array(CommandLine.arguments.dropFirst()))
        } catch {
            FileHandle.standardError.write(Data("vesper-vz: \(error)\n".utf8))
            exit(2)
        }

        if opts.showHelp {
            print(CLIOptions.usage)
            exit(0)
        }

        #if canImport(Virtualization)
        let server: VesperVZServer
        do {
            server = try VesperVZServer(socketPath: opts.socketPath, factory: AppleVZFactory())
        } catch {
            FileHandle.standardError.write(Data("vesper-vz: failed to start: \(error)\n".utf8))
            exit(1)
        }

        // Handle SIGINT / SIGTERM cleanly so active microVMs shut down and the socket is unlinked.
        signal(SIGINT, SIG_IGN)
        signal(SIGTERM, SIG_IGN)
        let sigInt = DispatchSource.makeSignalSource(signal: SIGINT, queue: .global())
        let sigTerm = DispatchSource.makeSignalSource(signal: SIGTERM, queue: .global())
        let shutdown: @Sendable () -> Void = {
            Task { await server.stop() }
        }
        sigInt.setEventHandler(handler: shutdown)
        sigTerm.setEventHandler(handler: shutdown)
        sigInt.resume()
        sigTerm.resume()

        await server.run()
        await server.stop()
        sigInt.cancel()
        sigTerm.cancel()
        #else
        FileHandle.standardError.write(Data("vesper-vz: Virtualization.framework is only available on macOS\n".utf8))
        exit(1)
        #endif
    }
}
