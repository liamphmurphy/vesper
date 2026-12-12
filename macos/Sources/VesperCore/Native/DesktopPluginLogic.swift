import Foundation
import VesperClient

/// Error thrown when `DesktopPluginLogic.resolveCommand` rejects a launch specification.
public struct DesktopPluginResolveError: Error, LocalizedError, Equatable, Sendable {
    public let code: String
    public let message: String
    public var errorDescription: String? { message }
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
        case let .ok(executable, arguments, environment, workingDirectory): return (executable, arguments, environment, workingDirectory)
        case let .err(code, message): throw DesktopPluginResolveError(code: code, message: message)
        }
    }

    public static func computeBundleSHA256(spec: WbDesktopPluginLaunchSpec, files: [String: String]) -> String { wbDesktopPluginComputeBundleSha256(spec: spec, files: files) }
    public static func validateBundleRelativePath(_ path: String) -> Bool { wbDesktopPluginValidateBundlePath(path: path) }
    public static func classifyWriteTool(name: String, readOnlyHint: Bool?) -> Bool { wbDesktopPluginClassifyWriteTool(name: name, readOnlyHint: readOnlyHint) }
    public static func webSocketURL(baseURL: URL) -> URL? { wbDesktopPluginWsUrl(baseUrl: baseURL.absoluteString).flatMap(URL.init(string:)) }
    public static func reconnectBackoffSeconds(attempt: Int) -> TimeInterval { wbDesktopPluginReconnectBackoffSecs(attempt: UInt32(max(0, attempt))) }
}
