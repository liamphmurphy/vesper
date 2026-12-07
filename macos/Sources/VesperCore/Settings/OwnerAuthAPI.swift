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
        try await client.get(shSetOwnerAuthPath(action: "status"), as: OwnerAuthStatus.self, timeout: timeout)
    }

    public static func setup(login: String, password: String, using client: APIClient, timeout: TimeInterval = 15) async -> OwnerCredentialsResult {
        await submit(action: "setup", login: login, password: password, using: client, timeout: timeout)
    }

    public static func login(login: String, password: String, using client: APIClient, timeout: TimeInterval = 15) async -> OwnerCredentialsResult {
        await submit(action: "login", login: login, password: password, using: client, timeout: timeout)
    }

    /// Changes the owner username and password (needs the app's session; the server signs out other browsers).
    public static func changePassword(login: String, password: String, using client: APIClient, timeout: TimeInterval = 15) async -> OwnerCredentialsResult {
        await submit(action: "password", login: login, password: password, using: client, timeout: timeout)
    }

    private static func submit(
        action: String,
        login: String,
        password: String,
        using client: APIClient,
        timeout: TimeInterval
    ) async -> OwnerCredentialsResult {
        let url: URL
        do {
            url = try client.makeURL(shSetOwnerAuthPath(action: action))
        } catch {
            return .failure(message: "Invalid auth path.", field: nil)
        }

        var req = URLRequest(url: url, timeoutInterval: timeout)
        req.httpMethod = "POST"
        req.setValue("application/json", forHTTPHeaderField: "Accept")
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        client.authorize(&req)
        req.httpBody = shSetOwnerAuthCredentialsBody(login: login, password: password)

        let data: Data
        let response: HTTPURLResponse
        do {
            (data, response) = try await client.rawRequest(req)
        } catch {
            return .failure(message: "Couldn't reach Vesper. Is the API running?", field: nil)
        }

        switch shSetOwnerAuthParseResponse(statusCode: Int64(response.statusCode), body: data) {
        case .success(let status):
            return .success(OwnerAuthStatus(claimed: status.claimed, passwordSet: status.passwordSet, signedIn: status.signedIn, login: status.login))
        case .failure(let message, let field):
            return .failure(message: message, field: field.flatMap(OwnerAuthField.init(rawValue:)))
        }
    }
}
