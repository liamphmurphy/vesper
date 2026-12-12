import Foundation
import VesperClient

/// Errors raised by `DesktopPluginLogic` and `DesktopPluginSupervisor`.
public enum DesktopPluginError: Error, LocalizedError, Equatable, Sendable {
    case invalidCommand(String), missingFlakeRef, missingPackageSpec, missingBundleDirectory
    case invalidBundlePath(String), bundleChecksumMismatch(expected: String, actual: String)
    case unsupportedSourceType(String), processFailed(String), protocolError(String), timeout(String)

    public var errorDescription: String? {
        switch self {
        case .invalidCommand(let m): return "Invalid plugin command: \(m)"
        case .missingFlakeRef: return "nix_flake plugin requires a non-empty flake_ref."
        case .missingPackageSpec: return "npx_uvx plugin requires a non-empty package_spec or command."
        case .missingBundleDirectory: return "scripted_bundle plugin requires a bundle directory."
        case .invalidBundlePath(let p): return "Invalid bundle relative path: \(p)"
        case let .bundleChecksumMismatch(e, a): return "Bundle SHA-256 mismatch: expected \(e), got \(a)"
        case .unsupportedSourceType(let s): return "Unsupported desktop plugin source type: \(s)"
        case .processFailed(let m): return "Plugin process error: \(m)"
        case .protocolError(let m): return "Plugin MCP protocol error: \(m)"
        case .timeout(let m): return "Plugin request timed out: \(m)"
        }
    }
}

/// Thin adapter delegating portable desktop-plugin logic to `rust/vesper-client`.
public enum DesktopPluginLogic {
    public static func interpolateVariables(_ input: String, variables: [String: String]) -> String {
        wbDesktopPluginInterpolateVars(input: input, variables: variables)
    }

    public static func resolveCommand(
        sourceType: String, spec: WbDesktopPluginLaunchSpec, bundleDir: URL?, variables: [String: String]
    ) throws -> (executable: String, arguments: [String], environment: [String: String], workingDirectory: String?) {
        let entry = bundleDir.flatMap { d in
            ["server.js", "server.ts", "server.py"].first { FileManager.default.fileExists(atPath: d.appendingPathComponent($0).path) }
        }
        switch wbDesktopPluginResolveCommand(
            sourceType: sourceType, spec: spec, bundleDir: bundleDir?.path, defaultBundleEntry: entry, variables: variables
        ) {
        case let .ok(executable, arguments, environment, workingDirectory):
            return (executable, arguments, environment, workingDirectory)
        case let .err(code, message):
            switch code {
            case "missing_flake_ref": throw DesktopPluginError.missingFlakeRef
            case "missing_package_spec": throw DesktopPluginError.missingPackageSpec
            case "missing_bundle_directory": throw DesktopPluginError.missingBundleDirectory
            case "unsupported_source_type": throw DesktopPluginError.unsupportedSourceType(sourceType)
            default: throw DesktopPluginError.invalidCommand(message)
            }
        }
    }

    public static func computeBundleSHA256(spec: WbDesktopPluginLaunchSpec, files: [String: String]) -> String {
        wbDesktopPluginComputeBundleSha256(spec: spec, files: files)
    }
    public static func validateBundleRelativePath(_ path: String) -> Bool { wbDesktopPluginValidateBundlePath(path: path) }
    public static func classifyWriteTool(name: String, readOnlyHint: Bool?) -> Bool {
        wbDesktopPluginClassifyWriteTool(name: name, readOnlyHint: readOnlyHint)
    }
    public static func webSocketURL(baseURL: URL) -> URL? { wbDesktopPluginWsUrl(baseUrl: baseURL.absoluteString).flatMap(URL.init(string:)) }
    public static func reconnectBackoffSeconds(attempt: Int) -> TimeInterval { wbDesktopPluginReconnectBackoffSecs(attempt: UInt32(max(0, attempt))) }
}
