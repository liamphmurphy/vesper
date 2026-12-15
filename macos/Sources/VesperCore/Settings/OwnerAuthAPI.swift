import Foundation
import VesperClient

public typealias OwnerCredentialsResult = ApiOwnerCredentialsResult

/// Calls `/api/v1/auth/*` (which sit outside the generated OpenAPI client because browsers call
/// them while signed out, and 400/401/429 responses return `{ message, field }` for the form).
public enum OwnerAuthAPI {
    public static func status(using client: APIClient, timeout: TimeInterval = 15) async throws -> OwnerAuthStatus {
        try await apiOwnerAuthStatus(config: client.rustSessionConfig, transport: client.asRustTransport(), timeoutSecs: timeout)
    }

    public static func setup(login: String, password: String, using client: APIClient, timeout: TimeInterval = 15) async -> OwnerCredentialsResult {
        await apiOwnerAuthSetup(config: client.rustSessionConfig, transport: client.asRustTransport(), login: login, password: password, timeoutSecs: timeout)
    }

    public static func login(login: String, password: String, using client: APIClient, timeout: TimeInterval = 15) async -> OwnerCredentialsResult {
        await apiOwnerAuthLogin(config: client.rustSessionConfig, transport: client.asRustTransport(), login: login, password: password, timeoutSecs: timeout)
    }

    /// Changes the owner username and password (needs the app's session; the server signs out other browsers).
    public static func changePassword(login: String, password: String, using client: APIClient, timeout: TimeInterval = 15) async -> OwnerCredentialsResult {
        await apiOwnerAuthChangePassword(config: client.rustSessionConfig, transport: client.asRustTransport(), login: login, password: password, timeoutSecs: timeout)
    }
}
