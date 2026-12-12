import XCTest
@testable import VesperCore

final class DesktopPluginLogicTests: XCTestCase {
    func testInterpolateVariablesReplacesWorktreeAndWorkspacePaths() {
        let vars = [
            "WORKTREE_LOCAL_PATH": "/Users/dev/worktrees/feat-1",
            "WORKSPACE_PATH": "/Users/dev/workspace",
        ]

        XCTAssertEqual(
            DesktopPluginLogic.interpolateVariables(
                "--root=${WORKTREE_LOCAL_PATH} --ws=${WORKSPACE_PATH}",
                variables: vars
            ),
            "--root=/Users/dev/worktrees/feat-1 --ws=/Users/dev/workspace"
        )
        // Unknown placeholders are left untouched.
        XCTAssertEqual(
            DesktopPluginLogic.interpolateVariables(
                "${WORKTREE_LOCAL_PATH}/${UNKNOWN_VAR}",
                variables: vars
            ),
            "/Users/dev/worktrees/feat-1/${UNKNOWN_VAR}"
        )
        // Single-pass replacement does not recursively expand replacement values.
        XCTAssertEqual(
            DesktopPluginLogic.interpolateVariables(
                "${WORKTREE_LOCAL_PATH}",
                variables: [
                    "WORKTREE_LOCAL_PATH": "${WORKSPACE_PATH}",
                    "WORKSPACE_PATH": "/should/not/expand",
                ]
            ),
            "${WORKSPACE_PATH}"
        )
    }

    func testResolveCommandLocalBinary() throws {
        let vars = ["WORKTREE_LOCAL_PATH": "/tmp/wt"]

        let relativeSpec = DesktopPluginLaunchSpec(
            command: "my-mcp-bin",
            args: ["--dir", "${WORKTREE_LOCAL_PATH}"],
            env: ["ROOT": "${WORKTREE_LOCAL_PATH}"]
        )
        let relative = try DesktopPluginLogic.resolveCommand(
            sourceType: "local_binary",
            spec: relativeSpec,
            bundleDir: nil,
            variables: vars
        )
        XCTAssertEqual(relative.executable, "/usr/bin/env")
        XCTAssertEqual(relative.arguments, ["my-mcp-bin", "--dir", "/tmp/wt"])
        XCTAssertEqual(relative.environment["ROOT"], "/tmp/wt")
        XCTAssertNil(relative.workingDirectory)

        let absoluteSpec = DesktopPluginLaunchSpec(
            command: "/usr/local/bin/my-mcp",
            args: ["--stdio"],
            workingDir: "${WORKTREE_LOCAL_PATH}"
        )
        let absolute = try DesktopPluginLogic.resolveCommand(
            sourceType: "local_binary",
            spec: absoluteSpec,
            bundleDir: nil,
            variables: vars
        )
        XCTAssertEqual(absolute.executable, "/usr/local/bin/my-mcp")
        XCTAssertEqual(absolute.arguments, ["--stdio"])
        XCTAssertEqual(absolute.workingDirectory, "/tmp/wt")
    }

    func testResolveCommandNpxAndUvx() throws {
        let npxSpec = DesktopPluginLaunchSpec(
            command: "npx",
            args: ["--verbose"],
            packageSpec: "@modelcontextprotocol/server-filesystem"
        )
        let npx = try DesktopPluginLogic.resolveCommand(
            sourceType: "npx_uvx",
            spec: npxSpec,
            bundleDir: nil,
            variables: [:]
        )
        XCTAssertEqual(npx.executable, "/usr/bin/env")
        XCTAssertEqual(npx.arguments, ["npx", "-y", "@modelcontextprotocol/server-filesystem", "--verbose"])

        let uvxSpec = DesktopPluginLaunchSpec(
            command: "uvx",
            args: ["--port", "0"],
            packageSpec: "mcp-server-git"
        )
        let uvx = try DesktopPluginLogic.resolveCommand(
            sourceType: "npx_uvx",
            spec: uvxSpec,
            bundleDir: nil,
            variables: [:]
        )
        XCTAssertEqual(uvx.executable, "/usr/bin/env")
        XCTAssertEqual(uvx.arguments, ["uvx", "mcp-server-git", "--port", "0"])
    }

    func testResolveCommandNixFlake() throws {
        let spec = DesktopPluginLaunchSpec(
            args: ["--workspace", "${WORKSPACE_PATH}"],
            flakeRef: "github:example/mcp-flake#server"
        )
        let resolved = try DesktopPluginLogic.resolveCommand(
            sourceType: "nix_flake",
            spec: spec,
            bundleDir: nil,
            variables: ["WORKSPACE_PATH": "/Users/dev/repo"]
        )
        XCTAssertEqual(resolved.executable, "/usr/bin/env")
        XCTAssertEqual(
            resolved.arguments,
            ["nix", "run", "github:example/mcp-flake#server", "--", "--workspace", "/Users/dev/repo"]
        )

        XCTAssertThrowsError(
            try DesktopPluginLogic.resolveCommand(
                sourceType: "nix_flake",
                spec: DesktopPluginLaunchSpec(),
                bundleDir: nil,
                variables: [:]
            )
        )
    }

    func testResolveCommandScriptedBundleDefaultsAndExplicitCommand() throws {
        let tmp = FileManager.default.temporaryDirectory
            .appendingPathComponent("vesper-plugin-test-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tmp, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tmp) }

        // Default to python3 server.py when server.py is present.
        let pyFile = tmp.appendingPathComponent("server.py")
        try Data("print('ok')\n".utf8).write(to: pyFile)
        let pyResolved = try DesktopPluginLogic.resolveCommand(
            sourceType: "scripted_bundle",
            spec: DesktopPluginLaunchSpec(args: ["--stdio"]),
            bundleDir: tmp,
            variables: [:]
        )
        XCTAssertEqual(pyResolved.executable, "/usr/bin/env")
        XCTAssertEqual(pyResolved.arguments, ["python3", "server.py", "--stdio"])
        XCTAssertEqual(pyResolved.workingDirectory, tmp.path)

        // Explicit command overrides auto-detection.
        let explicit = try DesktopPluginLogic.resolveCommand(
            sourceType: "scripted_bundle",
            spec: DesktopPluginLaunchSpec(command: "node", args: ["custom.mjs"]),
            bundleDir: tmp,
            variables: [:]
        )
        XCTAssertEqual(explicit.executable, "/usr/bin/env")
        XCTAssertEqual(explicit.arguments, ["node", "custom.mjs"])
        XCTAssertEqual(explicit.workingDirectory, tmp.path)
    }

    func testComputeBundleSHA256MatchesCanonicalVectorAndIsOrderIndependent() {
        let spec = DesktopPluginLaunchSpec(
            command: "node",
            args: ["server.js", "--port=8080"]
        )
        let filesA = [
            "server.js": "console.log(\"hi\");\n",
            "a/util.js": "export const x = 1;\n",
        ]
        let filesB = [
            "a/util.js": "export const x = 1;\n",
            "server.js": "console.log(\"hi\");\n",
        ]

        let shaA = DesktopPluginLogic.computeBundleSHA256(spec: spec, files: filesA)
        let shaB = DesktopPluginLogic.computeBundleSHA256(spec: spec, files: filesB)

        XCTAssertEqual(shaA, shaB)
        XCTAssertEqual(shaA, "afaf2062b1fc6096dfed14cec3d5a575d0bdd33e3649b04f7040e3b9d4d89eb9")

        // Changing args or flakeRef changes the digest.
        var modifiedSpec = spec
        modifiedSpec.flakeRef = "github:org/repo"
        XCTAssertNotEqual(
            DesktopPluginLogic.computeBundleSHA256(spec: modifiedSpec, files: filesA),
            shaA
        )
    }

    func testValidateBundleRelativePath() {
        XCTAssertTrue(DesktopPluginLogic.validateBundleRelativePath("server.js"))
        XCTAssertTrue(DesktopPluginLogic.validateBundleRelativePath("src/tools/index.ts"))
        XCTAssertTrue(DesktopPluginLogic.validateBundleRelativePath(".env.example"))

        XCTAssertFalse(DesktopPluginLogic.validateBundleRelativePath(""))
        XCTAssertFalse(DesktopPluginLogic.validateBundleRelativePath("../escape"))
        XCTAssertFalse(DesktopPluginLogic.validateBundleRelativePath("src/../../escape"))
        XCTAssertFalse(DesktopPluginLogic.validateBundleRelativePath("/etc/passwd"))
        XCTAssertFalse(DesktopPluginLogic.validateBundleRelativePath("a//b"))
        XCTAssertFalse(DesktopPluginLogic.validateBundleRelativePath("./server.js"))
        XCTAssertFalse(DesktopPluginLogic.validateBundleRelativePath("dir\\file.js"))
        XCTAssertFalse(DesktopPluginLogic.validateBundleRelativePath("bad\0path.js"))
    }

    func testClassifyWriteTool() {
        XCTAssertFalse(DesktopPluginLogic.classifyWriteTool(name: "delete_file", readOnlyHint: true))
        XCTAssertTrue(DesktopPluginLogic.classifyWriteTool(name: "get_status", readOnlyHint: false))

        XCTAssertFalse(DesktopPluginLogic.classifyWriteTool(name: "get_window", readOnlyHint: nil))
        XCTAssertFalse(DesktopPluginLogic.classifyWriteTool(name: "list_tabs", readOnlyHint: nil))
        XCTAssertFalse(DesktopPluginLogic.classifyWriteTool(name: "read_file", readOnlyHint: nil))
        XCTAssertFalse(DesktopPluginLogic.classifyWriteTool(name: "search_logs", readOnlyHint: nil))
        XCTAssertFalse(DesktopPluginLogic.classifyWriteTool(name: "tail_console", readOnlyHint: nil))
        XCTAssertFalse(DesktopPluginLogic.classifyWriteTool(name: "capture_screen", readOnlyHint: nil))
        XCTAssertFalse(DesktopPluginLogic.classifyWriteTool(name: "inspect_tree", readOnlyHint: nil))
        XCTAssertFalse(DesktopPluginLogic.classifyWriteTool(name: "describe_app", readOnlyHint: nil))
        XCTAssertFalse(DesktopPluginLogic.classifyWriteTool(name: "fetch_state", readOnlyHint: nil))
        XCTAssertFalse(DesktopPluginLogic.classifyWriteTool(name: "find_elements", readOnlyHint: nil))
        XCTAssertFalse(DesktopPluginLogic.classifyWriteTool(name: "show_diff", readOnlyHint: nil))

        XCTAssertTrue(DesktopPluginLogic.classifyWriteTool(name: "click_button", readOnlyHint: nil))
        XCTAssertTrue(DesktopPluginLogic.classifyWriteTool(name: "write_file", readOnlyHint: nil))
        XCTAssertTrue(DesktopPluginLogic.classifyWriteTool(name: "run_script", readOnlyHint: nil))
    }

    func testDesktopClientAndServerFrameRoundTrip() throws {
        let encoder = JSONEncoder()
        let decoder = JSONDecoder()

        let pluginState = DesktopPluginState(
            connectorId: "conn-1",
            slug: "xcode-sim",
            state: "running",
            pid: 4242,
            startedAt: "2026-12-12T00:00:00Z",
            lastError: nil
        )
        let hello = DesktopClientFrame.hello(
            deviceId: "dev-1",
            hostName: "MacBook Pro",
            platform: "macos",
            version: "1.2.3",
            plugins: [pluginState],
            worktreePaths: ["wt-1": "/Users/dev/wt-1"]
        )
        let helloData = try encoder.encode(hello)
        let decodedHello = try decoder.decode(DesktopClientFrame.self, from: helloData)
        XCTAssertEqual(decodedHello, hello)

        let heartbeat = DesktopClientFrame.heartbeat(
            deviceId: "dev-1",
            plugins: [pluginState],
            worktreePaths: nil
        )
        let hbData = try encoder.encode(heartbeat)
        XCTAssertEqual(try decoder.decode(DesktopClientFrame.self, from: hbData), heartbeat)

        let rpcResp = DesktopClientFrame.rpcResponse(
            requestId: "req-9",
            ok: true,
            result: .object(["tools": .array([.object(["name": .string("list_simulators")])])]),
            error: nil
        )
        let respData = try encoder.encode(rpcResp)
        XCTAssertEqual(try decoder.decode(DesktopClientFrame.self, from: respData), rpcResp)

        let welcomeJSON = """
        {"type":"welcome","session_id":"sess-1","server_version":"0.9.0","heartbeat_interval_sec":20}
        """
        let welcome = try decoder.decode(DesktopServerFrame.self, from: Data(welcomeJSON.utf8))
        XCTAssertEqual(welcome, .welcome(sessionId: "sess-1", serverVersion: "0.9.0", heartbeatIntervalSec: 20))
        XCTAssertEqual(try decoder.decode(DesktopServerFrame.self, from: try encoder.encode(welcome)), welcome)

        let reqJSON = """
        {"type":"rpc_request","request_id":"req-42","method":"call_tool","payload":{"connector_id":"conn-1","tool_name":"list_simulators"}}
        """
        let serverReq = try decoder.decode(DesktopServerFrame.self, from: Data(reqJSON.utf8))
        XCTAssertEqual(
            serverReq,
            .rpcRequest(
                requestId: "req-42",
                method: "call_tool",
                payload: .object([
                    "connector_id": .string("conn-1"),
                    "tool_name": .string("list_simulators"),
                ])
            )
        )
        XCTAssertEqual(try decoder.decode(DesktopServerFrame.self, from: try encoder.encode(serverReq)), serverReq)
    }

    func testWebSocketURLAndReconnectBackoff() {
        XCTAssertEqual(
            DesktopPluginLogic.webSocketURL(baseURL: URL(string: "http://127.0.0.1:8000")!)?.absoluteString,
            "ws://127.0.0.1:8000/api/v1/desktop-plugins/ws"
        )
        XCTAssertEqual(
            DesktopPluginLogic.webSocketURL(baseURL: URL(string: "https://vesper.example.com:8443/app")!)?.absoluteString,
            "wss://vesper.example.com:8443/api/v1/desktop-plugins/ws"
        )

        XCTAssertEqual(DesktopPluginLogic.reconnectBackoffSeconds(attempt: 0), 1)
        XCTAssertEqual(DesktopPluginLogic.reconnectBackoffSeconds(attempt: 1), 2)
        XCTAssertEqual(DesktopPluginLogic.reconnectBackoffSeconds(attempt: 4), 16)
        XCTAssertEqual(DesktopPluginLogic.reconnectBackoffSeconds(attempt: 5), 30)
        XCTAssertEqual(DesktopPluginLogic.reconnectBackoffSeconds(attempt: 99), 30)
    }
}
