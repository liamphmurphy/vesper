import Foundation
import VesperClient

/// Errors raised by `DesktopPluginLogic` and `DesktopPluginSupervisor`.
public enum DesktopPluginError: Error, LocalizedError, Equatable, Sendable {
    case invalidCommand(String)
    case missingFlakeRef
    case missingPackageSpec
    case missingBundleDirectory
    case invalidBundlePath(String)
    case bundleChecksumMismatch(expected: String, actual: String)
    case unsupportedSourceType(String)
    case processFailed(String)
    case protocolError(String)
    case timeout(String)

    public var errorDescription: String? {
        switch self {
        case .invalidCommand(let msg): return "Invalid plugin command: \(msg)"
        case .missingFlakeRef: return "nix_flake plugin requires a non-empty flake_ref."
        case .missingPackageSpec: return "npx_uvx plugin requires a non-empty package_spec or command."
        case .missingBundleDirectory: return "scripted_bundle plugin requires a bundle directory."
        case .invalidBundlePath(let path): return "Invalid bundle relative path: \(path)"
        case let .bundleChecksumMismatch(expected, actual): return "Bundle SHA-256 mismatch: expected \(expected), got \(actual)"
        case .unsupportedSourceType(let sourceType): return "Unsupported desktop plugin source type: \(sourceType)"
        case .processFailed(let msg): return "Plugin process error: \(msg)"
        case .protocolError(let msg): return "Plugin MCP protocol error: \(msg)"
        case .timeout(let msg): return "Plugin request timed out: \(msg)"
        }
    }
}

/// Thin adapter delegating portable desktop-plugin logic to `rust/vesper-client`.
public enum DesktopPluginLogic {
    public static func interpolateVariables(_ input: String, variables: [String: String]) -> String {
        wbDesktopPluginInterpolateVars(input: input, variables: variables)
    }

    public static func resolveCommand(
        sourceType: String,
        spec: WbDesktopPluginLaunchSpec,
        bundleDir: URL?,
        variables: [String: String]
    ) throws -> (executable: String, arguments: [String], environment: [String: String], workingDirectory: String?) {
        let defaultEntry = bundleDir.flatMap { dir in
            ["server.js", "server.ts", "server.py"].first {
                FileManager.default.fileExists(atPath: dir.appendingPathComponent($0).path)
            }
        }
        switch wbDesktopPluginResolveCommand(
            sourceType: sourceType,
            spec: spec,
            bundleDir: bundleDir?.path,
            defaultBundleEntry: defaultEntry,
            variables: variables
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

    public static func validateBundleRelativePath(_ path: String) -> Bool {
        wbDesktopPluginValidateBundlePath(path: path)
    }

    public static func classifyWriteTool(name: String, readOnlyHint: Bool?) -> Bool {
        wbDesktopPluginClassifyWriteTool(name: name, readOnlyHint: readOnlyHint)
    }

    public static func webSocketURL(baseURL: URL) -> URL? {
        wbDesktopPluginWsUrl(baseUrl: baseURL.absoluteString).flatMap(URL.init(string:))
    }

    public static func reconnectBackoffSeconds(attempt: Int) -> TimeInterval {
        wbDesktopPluginReconnectBackoffSecs(attempt: UInt32(max(0, attempt)))
    }
}
