import CryptoKit
import Foundation
import Security

/// Security validation and authentication helpers for the loopback Apple Foundation Models HTTP bridge.
public enum AppleFoundationBridgeSecurity: Sendable {
    /// Environment variable passed from `Vesper.app` to `vesper app` carrying the per-launch bearer secret.
    public static let tokenEnvName = "VESPER_APPLE_FOUNDATION_TOKEN"

    public enum RequestValidationResult: Sendable, Equatable {
        case allowed
        case forbidden(String)
        case unauthorized(String)
    }

    /// Generates a cryptographically random 32-byte lowercase hex bearer token (64 hex chars).
    public static func generateAuthToken() -> String {
        var bytes = [UInt8](repeating: 0, count: 32)
        let status = SecRandomCopyBytes(kSecRandomDefault, bytes.count, &bytes)
        if status != errSecSuccess {
            let key = SymmetricKey(size: .bits256)
            bytes = key.withUnsafeBytes { Array($0) }
        }
        return bytes.map { String(format: "%02x", $0) }.joined()
    }

    /// Constant-time UTF-8 string comparison to prevent timing side-channels on bearer tokens.
    public static func constantTimeEqual(_ lhs: String, _ rhs: String) -> Bool {
        let a = Array(lhs.utf8)
        let b = Array(rhs.utf8)
        var diff: UInt8 = a.count == b.count ? 0 : 1
        let maxLen = max(a.count, b.count)
        for i in 0 ..< maxLen {
            let ba = i < a.count ? a[i] : 0
            let bb = i < b.count ? b[i] : 0
            diff |= (ba ^ bb)
        }
        return diff == 0
    }

    /// Strict Host header allowlist matching loopback addresses for the exact bridge port.
    /// Blocks DNS rebinding attacks where a malicious domain resolves to 127.0.0.1.
    public static func isAllowedHost(_ host: String, port: UInt16) -> Bool {
        let normalized = host.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return normalized == "127.0.0.1:\(port)"
            || normalized == "localhost:\(port)"
            || normalized == "[::1]:\(port)"
    }

    /// Validates an incoming HTTP request to the loopback bridge against cross-origin browser
    /// requests, DNS rebinding, and unauthenticated local callers.
    public static func validateRequest(
        headers: [(name: String, value: String)],
        port: UInt16,
        expectedToken: String
    ) -> RequestValidationResult {
        var hostValues: [String] = []
        var authValues: [String] = []

        for (rawName, rawValue) in headers {
            let name = rawName.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
            let value = rawValue.trimmingCharacters(in: .whitespacesAndNewlines)

            switch name {
            case "origin":
                if !value.isEmpty {
                    return .forbidden("Cross-origin requests are not allowed.")
                }
            case "sec-fetch-site":
                let site = value.lowercased()
                if !site.isEmpty && site != "none" {
                    return .forbidden("Cross-site requests are not allowed.")
                }
            case "host":
                hostValues.append(value)
            case "authorization":
                authValues.append(value)
            default:
                break
            }
        }

        guard hostValues.count == 1, isAllowedHost(hostValues[0], port: port) else {
            return .forbidden("Invalid or missing Host header.")
        }

        let trimmedExpected = expectedToken.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedExpected.isEmpty else {
            return .unauthorized("Bridge authentication is not configured.")
        }

        guard authValues.count == 1 else {
            return .unauthorized("Missing or invalid authorization token.")
        }

        let auth = authValues[0]
        guard let spaceIdx = auth.firstIndex(where: { $0.isWhitespace }) else {
            return .unauthorized("Missing or invalid authorization token.")
        }
        let scheme = auth[..<spaceIdx].lowercased()
        let providedToken = auth[spaceIdx...].trimmingCharacters(in: .whitespacesAndNewlines)
        guard scheme == "bearer", !providedToken.isEmpty, constantTimeEqual(providedToken, trimmedExpected) else {
            return .unauthorized("Missing or invalid authorization token.")
        }

        return .allowed
    }

    /// Dictionary convenience overload for callers and tests.
    public static func validateRequest(
        headers: [String: String],
        port: UInt16,
        expectedToken: String
    ) -> RequestValidationResult {
        validateRequest(
            headers: headers.map { (name: $0.key, value: $0.value) },
            port: port,
            expectedToken: expectedToken
        )
    }
}
