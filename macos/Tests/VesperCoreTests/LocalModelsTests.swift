import XCTest
@testable import VesperCore

final class LocalModelsTests: XCTestCase {
    func testLocalModelsLogicDefaultsLabelsAndTones() {
        XCTAssertEqual(LocalModelsLogic.defaultBaseURL(for: .ollama), "http://127.0.0.1:11434/v1")
        XCTAssertEqual(LocalModelsLogic.defaultBaseURL(for: .mlx), "http://127.0.0.1:8080/v1")
        XCTAssertEqual(LocalModelsLogic.defaultBaseURL(for: .openaiCompat), "http://127.0.0.1:1234/v1")
        XCTAssertEqual(LocalModelsLogic.defaultBaseURL(for: .appleFoundation), "http://127.0.0.1:11439/v1")

        XCTAssertEqual(LocalModelsLogic.kindLabel(.ollama), "Ollama")
        XCTAssertEqual(LocalModelsLogic.kindLabel(.mlx), "MLX Server")
        XCTAssertEqual(LocalModelsLogic.kindLabel(.openaiCompat), "OpenAI-Compatible")
        XCTAssertEqual(LocalModelsLogic.kindLabel(.appleFoundation), "Apple Foundation Models")
        XCTAssertEqual(peLlmKindLabel(rawKind: "mlx"), "MLX Server")
        XCTAssertEqual(peLlmKindLabel(rawKind: "custom_runtime"), "custom_runtime")
        XCTAssertEqual(peLlmKindLabel(rawKind: ""), "Local")

        let okProvider = LocalModelProvider(id: "p1", name: "Ollama", enabled: true, lastStatus: "ok")
        let errProvider = LocalModelProvider(id: "p2", name: "MLX", enabled: true, lastStatus: "error")
        let pendingProvider = LocalModelProvider(id: "p3", name: "LM Studio", enabled: false, lastStatus: "")

        XCTAssertEqual(LocalModelsLogic.statusTone(for: okProvider), "done")
        XCTAssertEqual(LocalModelsLogic.statusTone(for: errProvider), "blocked")
        XCTAssertEqual(LocalModelsLogic.statusTone(for: pendingProvider), "muted")
    }

    func testProvidersAndStatusCodableRoundTrip() throws {
        let statusJSON = """
        {
          "providers": [
            {
              "id": "prov-1",
              "workspace_id": "ws-1",
              "name": "Local Ollama",
              "kind": "ollama",
              "base_url": "http://127.0.0.1:11434/v1",
              "has_api_key": true,
              "default_model": "qwen2.5:14b",
              "fast_model": "llama3.2:3b",
              "deep_model": "deepseek-r1:32b",
              "enabled": true,
              "auto_fallback": true,
              "background_tasks_local": false,
              "discovered_models": [
                {
                  "id": "qwen2.5:14b",
                  "owned_by": "library",
                  "context_window": 32768
                },
                {
                  "id": "llama3.2:3b"
                }
              ],
              "last_checked_at": "2026-11-29T20:00:00Z",
              "last_status": "ok",
              "last_error": "",
              "created_at": "2026-11-29T19:00:00Z",
              "updated_at": "2026-11-29T20:00:00Z"
            },
            {
              "id": "prov-minimal"
            }
          ],
          "models": [
            {
              "provider_id": "prov-1",
              "provider_name": "Local Ollama",
              "provider_kind": "ollama",
              "model_id": "qwen2.5:14b",
              "owned_by": "library",
              "context_window": 32768,
              "tiers": ["default"]
            }
          ],
          "auto_fallback": true,
          "background_tasks_local": false,
          "has_healthy_provider": true
        }
        """.data(using: .utf8)!

        let decoded = try JSONDecoder().decode(LocalModelsStatusResponse.self, from: statusJSON)
        XCTAssertEqual(decoded.providers.count, 2)
        XCTAssertEqual(decoded.models.count, 1)
        XCTAssertTrue(decoded.autoFallback)
        XCTAssertFalse(decoded.backgroundTasksLocal)
        XCTAssertTrue(decoded.hasHealthyProvider)

        let first = decoded.providers[0]
        XCTAssertEqual(first.id, "prov-1")
        XCTAssertEqual(first.workspaceId, "ws-1")
        XCTAssertEqual(first.providerKind, .ollama)
        XCTAssertEqual(first.baseURL, "http://127.0.0.1:11434/v1")
        XCTAssertTrue(first.hasAPIKey)
        XCTAssertEqual(first.defaultModel, "qwen2.5:14b")
        XCTAssertEqual(first.fastModel, "llama3.2:3b")
        XCTAssertEqual(first.deepModel, "deepseek-r1:32b")
        XCTAssertTrue(first.enabled)
        XCTAssertTrue(first.autoFallback)
        XCTAssertFalse(first.backgroundTasksLocal)
        XCTAssertEqual(first.discoveredModels.count, 2)
        XCTAssertEqual(first.discoveredModels[0].contextWindow, 32768)
        XCTAssertEqual(first.discoveredModels[1].ownedBy, "")
        XCTAssertEqual(first.lastStatus, "ok")

        let minimal = decoded.providers[1]
        XCTAssertEqual(minimal.id, "prov-minimal")
        XCTAssertEqual(minimal.discoveredModels, [])
        XCTAssertEqual(minimal.lastStatus, "")

        let model = decoded.models[0]
        XCTAssertEqual(model.id, "prov-1:qwen2.5:14b")
        XCTAssertEqual(model.tiers, ["default"])

        // Round-trip status response
        let reencoded = try JSONEncoder().encode(decoded)
        let roundTripped = try JSONDecoder().decode(LocalModelsStatusResponse.self, from: reencoded)
        XCTAssertEqual(roundTripped, decoded)

        // Providers list and single provider envelope round-trip
        let listResp = LocalModelsProvidersResponse(providers: [first])
        let listRT = try JSONDecoder().decode(LocalModelsProvidersResponse.self, from: JSONEncoder().encode(listResp))
        XCTAssertEqual(listRT, listResp)

        let singleResp = LocalModelProviderResponse(provider: first)
        let singleRT = try JSONDecoder().decode(LocalModelProviderResponse.self, from: JSONEncoder().encode(singleResp))
        XCTAssertEqual(singleRT, singleResp)
    }

    func testPrivacyLocksAndToggleCodableRoundTrip() throws {
        let locksJSON = """
        {
          "spaces": [
            {"id": "sp-1", "name": "Health Notes", "local_only": true}
          ],
          "personas": [
            {"id": "per-1", "name": "Private Counsel", "local_only": true}
          ]
        }
        """.data(using: .utf8)!

        let locks = try JSONDecoder().decode(LocalPrivacyLocksResponse.self, from: locksJSON)
        XCTAssertEqual(locks.spaces.count, 1)
        XCTAssertEqual(locks.spaces[0].id, "sp-1")
        XCTAssertEqual(locks.spaces[0].name, "Health Notes")
        XCTAssertTrue(locks.spaces[0].localOnly)
        XCTAssertEqual(locks.personas.count, 1)
        XCTAssertEqual(locks.personas[0].id, "per-1")
        XCTAssertEqual(locks.personas[0].name, "Private Counsel")
        XCTAssertTrue(locks.personas[0].localOnly)

        let locksRT = try JSONDecoder().decode(LocalPrivacyLocksResponse.self, from: JSONEncoder().encode(locks))
        XCTAssertEqual(locksRT, locks)

        let emptyLocks = try JSONDecoder().decode(LocalPrivacyLocksResponse.self, from: Data("{}".utf8))
        XCTAssertEqual(emptyLocks.spaces, [])
        XCTAssertEqual(emptyLocks.personas, [])

        let toggleJSON = """
        {"id": "sp-1", "local_only": true}
        """.data(using: .utf8)!
        let toggle = try JSONDecoder().decode(LocalOnlyToggleResponse.self, from: toggleJSON)
        XCTAssertEqual(toggle.id, "sp-1")
        XCTAssertTrue(toggle.localOnly)
        let toggleRT = try JSONDecoder().decode(LocalOnlyToggleResponse.self, from: JSONEncoder().encode(toggle))
        XCTAssertEqual(toggleRT, toggle)
    }

    func testLocalModelsAPIRequestPathsMethodsAndPayloads() throws {
        let createReq = LocalModelsAPI.createProvider(
            name: "MLX Local",
            kind: .mlx,
            baseURL: "http://127.0.0.1:8080/v1",
            apiKey: "secret-key",
            defaultModel: "mlx-community/Qwen2.5-7B-Instruct-4bit",
            fastModel: "mlx-community/Llama-3.2-3B-Instruct-4bit",
            deepModel: "mlx-community/Qwen2.5-32B-Instruct-4bit",
            enabled: true,
            autoFallback: true,
            backgroundTasksLocal: true
        )
        XCTAssertEqual(createReq.method, "POST")
        XCTAssertEqual(createReq.path, "/api/v1/local-models/providers")
        let (createData, createContentType) = try XCTUnwrap(createReq.body?.encode())
        XCTAssertEqual(createContentType, "application/json")
        let createObj = try XCTUnwrap(JSONSerialization.jsonObject(with: createData) as? [String: Any])
        XCTAssertEqual(createObj["name"] as? String, "MLX Local")
        XCTAssertEqual(createObj["kind"] as? String, "mlx")
        XCTAssertEqual(createObj["base_url"] as? String, "http://127.0.0.1:8080/v1")
        XCTAssertEqual(createObj["api_key"] as? String, "secret-key")
        XCTAssertEqual(createObj["default_model"] as? String, "mlx-community/Qwen2.5-7B-Instruct-4bit")
        XCTAssertEqual(createObj["fast_model"] as? String, "mlx-community/Llama-3.2-3B-Instruct-4bit")
        XCTAssertEqual(createObj["deep_model"] as? String, "mlx-community/Qwen2.5-32B-Instruct-4bit")
        XCTAssertEqual(createObj["enabled"] as? Bool, true)
        XCTAssertEqual(createObj["auto_fallback"] as? Bool, true)
        XCTAssertEqual(createObj["background_tasks_local"] as? Bool, true)

        let patchReq = LocalModelsAPI.patchProvider(
            id: "prov/1",
            defaultModel: "llama3.2:latest",
            autoFallback: false
        )
        XCTAssertEqual(patchReq.method, "PATCH")
        XCTAssertEqual(patchReq.path, "/api/v1/local-models/providers/prov%2F1")
        XCTAssertEqual(patchReq.template, "/local-models/providers/{id}")
        let (patchData, _) = try XCTUnwrap(patchReq.body?.encode())
        let patchObj = try XCTUnwrap(JSONSerialization.jsonObject(with: patchData) as? [String: Any])
        XCTAssertEqual(patchObj["default_model"] as? String, "llama3.2:latest")
        XCTAssertEqual(patchObj["auto_fallback"] as? Bool, false)
        XCTAssertNil(patchObj["name"])

        // Mutating local model providers must also refresh the chat model picker and bootstrap state.
        XCTAssertTrue(LocalModelsAPI.invalidation.matches(API.listChatModels().key))
        XCTAssertTrue(LocalModelsAPI.invalidation.resources.contains("bootstrap"))
    }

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
