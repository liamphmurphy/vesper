import XCTest
@testable import VesperCore

final class SettingsHelpersTests: XCTestCase {
    func testOwnerAuthAPIParsesFieldAndRateLimitErrors() async throws {
        let transport: HTTPTransport = { req in
            let url = req.url!
            if url.path == "/api/v1/auth/status" {
                let body = Data(#"{"claimed":true,"password_set":false,"signed_in":true,"login":"liam"}"#.utf8)
                return (body, HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!)
            }
            if url.path == "/api/v1/auth/setup" {
                let body = Data(#"{"message":"use 8 to 256 characters","field":"password"}"#.utf8)
                return (body, HTTPURLResponse(url: url, statusCode: 400, httpVersion: nil, headerFields: nil)!)
            }
            let body = Data(#"{"message":"That username and password don't match."}"#.utf8)
            return (body, HTTPURLResponse(url: url, statusCode: 401, httpVersion: nil, headerFields: nil)!)
        }
        let client = APIClient(baseURL: URL(string: "http://localhost:8080")!, sessionToken: "tok", transport: transport)

        let status = try await OwnerAuthAPI.status(using: client)
        XCTAssertEqual(status, OwnerAuthStatus(claimed: true, passwordSet: false, signedIn: true, login: "liam"))

        let setupRes = await OwnerAuthAPI.setup(login: "liam", password: "short", using: client)
        XCTAssertEqual(setupRes, .failure(message: "use 8 to 256 characters", field: .password))

        let loginRes = await OwnerAuthAPI.login(login: "liam", password: "wrong", using: client)
        XCTAssertEqual(loginRes, .failure(message: "That username and password don't match.", field: nil))
    }
}
