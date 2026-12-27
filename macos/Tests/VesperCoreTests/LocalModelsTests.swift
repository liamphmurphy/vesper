import XCTest
@testable import VesperCore

final class LocalModelsTests: XCTestCase {
    func testAppleFoundationBridgeTokenGenerationAndConstantTimeEqual() {
        let t1 = AppleFoundationBridgeSecurity.generateAuthToken()
        let t2 = AppleFoundationBridgeSecurity.generateAuthToken()
        XCTAssertEqual(t1.count, 64)
        XCTAssertEqual(t2.count, 64)
        XCTAssertNotEqual(t1, t2)
        let hexChars = CharacterSet(charactersIn: "0123456789abcdef")
        XCTAssertTrue(t1.unicodeScalars.allSatisfy { hexChars.contains($0) })

        XCTAssertTrue(AppleFoundationBridgeSecurity.constantTimeEqual("abc123", "abc123"))
        XCTAssertTrue(AppleFoundationBridgeSecurity.constantTimeEqual("", ""))
        XCTAssertFalse(AppleFoundationBridgeSecurity.constantTimeEqual("abc123", "abc124"))
        XCTAssertFalse(AppleFoundationBridgeSecurity.constantTimeEqual("abc123", "abc1234"))
        XCTAssertFalse(AppleFoundationBridgeSecurity.constantTimeEqual("abc", ""))
    }

    func testAppleFoundationBridgeHostValidation() {
        let port: UInt16 = 11439
        let token = "deadbeef0123456789"

        for allowedHost in ["127.0.0.1:11439", "localhost:11439", "LOCALHOST:11439", "[::1]:11439"] {
            XCTAssertTrue(AppleFoundationBridgeSecurity.isAllowedHost(allowedHost, port: port))
            let res = AppleFoundationBridgeSecurity.validateRequest(
                headers: [
                    "Host": allowedHost,
                    "Authorization": "Bearer \(token)",
                ],
                port: port,
                expectedToken: token
            )
            XCTAssertEqual(res, .allowed, "expected allowed for Host=\(allowedHost)")
        }

        let rejectedHosts = [
            "",
            "127.0.0.1",
            "localhost",
            "[::1]",
            "127.0.0.1:8080",
            "evil.com:11439",
            "127.0.0.1.evil.com:11439",
            "localhost.evil.com:11439",
            "192.168.1.5:11439",
        ]
        for badHost in rejectedHosts {
            XCTAssertFalse(AppleFoundationBridgeSecurity.isAllowedHost(badHost, port: port))
            let res = AppleFoundationBridgeSecurity.validateRequest(
                headers: [
                    "Host": badHost,
                    "Authorization": "Bearer \(token)",
                ],
                port: port,
                expectedToken: token
            )
            guard case .forbidden = res else {
                return XCTFail("expected .forbidden for Host=\(badHost), got \(res)")
            }
        }

        // Missing Host header -> 403 Forbidden
        let missingHost = AppleFoundationBridgeSecurity.validateRequest(
            headers: ["Authorization": "Bearer \(token)"],
            port: port,
            expectedToken: token
        )
        guard case .forbidden = missingHost else {
            return XCTFail("expected .forbidden for missing Host, got \(missingHost)")
        }

        // Duplicate Host headers -> 403 Forbidden
        let dupHost = AppleFoundationBridgeSecurity.validateRequest(
            headers: [
                (name: "host", value: "127.0.0.1:11439"),
                (name: "host", value: "evil.com:11439"),
                (name: "authorization", value: "Bearer \(token)"),
            ],
            port: port,
            expectedToken: token
        )
        guard case .forbidden = dupHost else {
            return XCTFail("expected .forbidden for duplicate Host headers, got \(dupHost)")
        }
    }

    func testAppleFoundationBridgeOriginAndSecFetchSiteRejection() {
        let port: UInt16 = 11439
        let token = "secret-bridge-token"

        // Any non-empty Origin header must be rejected with 403 Forbidden (even with valid Host & Bearer)
        for origin in ["https://evil.example", "http://127.0.0.1:3000", "http://localhost:8080", "null"] {
            let res = AppleFoundationBridgeSecurity.validateRequest(
                headers: [
                    "Host": "127.0.0.1:11439",
                    "Origin": origin,
                    "Authorization": "Bearer \(token)",
                ],
                port: port,
                expectedToken: token
            )
            guard case .forbidden = res else {
                return XCTFail("expected .forbidden for Origin=\(origin), got \(res)")
            }
        }

        // Duplicate Origin header (one empty, one non-empty) must still be rejected
        let dupOrigin = AppleFoundationBridgeSecurity.validateRequest(
            headers: [
                (name: "host", value: "127.0.0.1:11439"),
                (name: "origin", value: ""),
                (name: "origin", value: "https://evil.example"),
                (name: "authorization", value: "Bearer \(token)"),
            ],
            port: port,
            expectedToken: token
        )
        guard case .forbidden = dupOrigin else {
            return XCTFail("expected .forbidden for duplicate Origin header, got \(dupOrigin)")
        }

        // Sec-Fetch-Site other than empty/"none" must be rejected with 403 Forbidden
        for site in ["cross-site", "same-site", "same-origin", "CROSS-SITE"] {
            let res = AppleFoundationBridgeSecurity.validateRequest(
                headers: [
                    "Host": "127.0.0.1:11439",
                    "Sec-Fetch-Site": site,
                    "Authorization": "Bearer \(token)",
                ],
                port: port,
                expectedToken: token
            )
            guard case .forbidden = res else {
                return XCTFail("expected .forbidden for Sec-Fetch-Site=\(site), got \(res)")
            }
        }

        // Sec-Fetch-Site: none or empty is allowed when Host & Bearer are valid
        for okSite in ["", "none", "NONE"] {
            let res = AppleFoundationBridgeSecurity.validateRequest(
                headers: [
                    "Host": "127.0.0.1:11439",
                    "Sec-Fetch-Site": okSite,
                    "Authorization": "Bearer \(token)",
                ],
                port: port,
                expectedToken: token
            )
            XCTAssertEqual(res, .allowed, "expected .allowed for Sec-Fetch-Site=\(okSite)")
        }
    }

    func testAppleFoundationBridgeBearerAuthValidation() {
        let port: UInt16 = 11439
        let token = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"

        // Valid Bearer (case-insensitive scheme)
        XCTAssertEqual(
            AppleFoundationBridgeSecurity.validateRequest(
                headers: ["Host": "127.0.0.1:11439", "Authorization": "Bearer \(token)"],
                port: port,
                expectedToken: token
            ),
            .allowed
        )
        XCTAssertEqual(
            AppleFoundationBridgeSecurity.validateRequest(
                headers: ["Host": "127.0.0.1:11439", "Authorization": "bearer \(token)"],
                port: port,
                expectedToken: token
            ),
            .allowed
        )

        // Missing Authorization -> 401 Unauthorized
        let missing = AppleFoundationBridgeSecurity.validateRequest(
            headers: ["Host": "127.0.0.1:11439"],
            port: port,
            expectedToken: token
        )
        guard case .unauthorized = missing else {
            return XCTFail("expected .unauthorized for missing Authorization, got \(missing)")
        }

        // Invalid Authorization values -> 401 Unauthorized
        let badAuths = [
            "",
            "Bearer",
            "Bearer ",
            "Bearer wrong-token",
            "Basic \(token)",
            token,
        ]
        for auth in badAuths {
            let res = AppleFoundationBridgeSecurity.validateRequest(
                headers: ["Host": "127.0.0.1:11439", "Authorization": auth],
                port: port,
                expectedToken: token
            )
            guard case .unauthorized = res else {
                return XCTFail("expected .unauthorized for Authorization=\(auth), got \(res)")
            }
        }

        // Empty expectedToken fails closed -> 401 Unauthorized
        let emptyExpected = AppleFoundationBridgeSecurity.validateRequest(
            headers: ["Host": "127.0.0.1:11439", "Authorization": "Bearer \(token)"],
            port: port,
            expectedToken: ""
        )
        guard case .unauthorized = emptyExpected else {
            return XCTFail("expected .unauthorized when expectedToken is empty, got \(emptyExpected)")
        }

        // Duplicate Authorization headers -> 401 Unauthorized
        let dupAuth = AppleFoundationBridgeSecurity.validateRequest(
            headers: [
                (name: "host", value: "127.0.0.1:11439"),
                (name: "authorization", value: "Bearer \(token)"),
                (name: "authorization", value: "Bearer wrong"),
            ],
            port: port,
            expectedToken: token
        )
        guard case .unauthorized = dupAuth else {
            return XCTFail("expected .unauthorized for duplicate Authorization headers, got \(dupAuth)")
        }
    }
}
