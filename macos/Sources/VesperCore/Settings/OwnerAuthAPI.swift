import Foundation
import VesperClient

public enum OwnerCredentialsResult: Sendable, Equatable {
    case success(OwnerAuthStatus)
    case failure(message: String, field: OwnerAuthField?)
}

/// Calls `/api/v1/auth/*` (which sit outside the generated OpenAPI client because browsers call
/// them while signed out, and 400/401/429 responses return `{ message, field }` for the form).
public enum OwnerAuthAPI {
    public static func status(using client: APIClient, timeout: TimeInterval = 15) async throws -> OwnerAuthStatus {
        let s = try await apiOwnerAuthStatus(
            config: client.rustSessionConfig,
            transport: client.asRustTransport(),
            timeoutSecs: timeout
        )
        return OwnerAuthStatus(claimed: s.claimed, passwordSet: s.passwordSet, signedIn: s.signedIn, login: s.login)
    }

    public static func setup(login: String, password: String, using client: APIClient, timeout: TimeInterval = 15) async -> OwnerCredentialsResult {
        mapResult(await apiOwnerAuthSetup(config: client.rustSessionConfig, transport: client.asRustTransport(), login: login, password: password, timeoutSecs: timeout))
    }

    public static func login(login: String, password: String, using client: APIClient, timeout: TimeInterval = 15) async -> OwnerCredentialsResult {
        mapResult(await apiOwnerAuthLogin(config: client.rustSessionConfig, transport: client.asRustTransport(), login: login, password: password, timeoutSecs: timeout))
    }

    /// Changes the owner username and password (needs the app's session; the server signs out other browsers).
    public static func changePassword(login: String, password: String, using client: APIClient, timeout: TimeInterval = 15) async -> OwnerCredentialsResult {
        mapResult(await apiOwnerAuthChangePassword(config: client.rustSessionConfig, transport: client.asRustTransport(), login: login, password: password, timeoutSecs: timeout))
    }

    private static func mapResult(_ res: ApiOwnerCredentialsResult) -> OwnerCredentialsResult {
        switch res {
        case .success(let s):
            return .success(OwnerAuthStatus(claimed: s.claimed, passwordSet: s.passwordSet, signedIn: s.signedIn, login: s.login))
        case .failure(let message, let field):
            return .failure(message: message, field: field.flatMap(OwnerAuthField.init(rawValue:)))
        }
    }
}
