import XCTest
import VesperClient
@testable import VesperCore

final class DesktopPluginLogicTests: XCTestCase {
    private func makeSpec(
        command: String = "",
        args: [String] = [],
        env: [String: String] = [:],
        flakeRef: String? = nil,
        packageSpec: String? = nil,
        workingDir: String? = nil,
        idleTimeoutSec: Int32? = nil,
        requestedCapabilities: [String] = []
    ) -> WbDesktopPluginLaunchSpec {
        WbDesktopPluginLaunchSpec(
            command: command,
            args: args,
            env: env,
            flakeRef: flakeRef,
            packageSpec: packageSpec,
            workingDir: workingDir,
            idleTimeoutSec: idleTimeoutSec,
            requestedCapabilities: requestedCapabilities
        )
    }

    func testInterpolateVariablesReplacesWorktreeAndWorkspacePaths() {
        let vars = [
            "WORKTREE_LOCAL_PATH": "/Users/dev/worktrees/feat-1",
            "WORKSPACE_PATH": "/Users/dev/workspace",
        ]
        XCTAssertEqual(
            DesktopPluginLogic.interpolateVariables("--root=${WORKTREE_LOCAL_PATH} --ws=${WORKSPACE_PATH}", variables: vars),
            "--root=/Users/dev/worktrees/feat-1 --ws=/Users/dev/workspace"
        )
        XCTAssertEqual(
            DesktopPluginLogic.interpolateVariables("${WORKTREE_LOCAL_PATH}/${UNKNOWN_VAR}", variables: vars),
            "/Users/dev/worktrees/feat-1/${UNKNOWN_VAR}"
        )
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
        let relative = try DesktopPluginLogic.resolveCommand(
            sourceType: "local_binary",
            spec: makeSpec(command: "my-mcp-bin", args: ["--dir", "${WORKTREE_LOCAL_PATH}"], env: ["ROOT": "${WORKTREE_LOCAL_PATH}"]),
            bundleDir: nil,
            variables: vars
        )
        XCTAssertEqual(relative.executable, "/usr/bin/env")
        XCTAssertEqual(relative.arguments, ["my-mcp-bin", "--dir", "/tmp/wt"])
        XCTAssertEqual(relative.environment["ROOT"], "/tmp/wt")
        XCTAssertNil(relative.workingDirectory)

        let absolute = try DesktopPluginLogic.resolveCommand(
            sourceType: "local_binary",
            spec: makeSpec(command: "/usr/local/bin/my-mcp", args: ["--stdio"], workingDir: "${WORKTREE_LOCAL_PATH}"),
            bundleDir: nil,
            variables: vars
        )
        XCTAssertEqual(absolute.executable, "/usr/local/bin/my-mcp")
        XCTAssertEqual(absolute.arguments, ["--stdio"])
        XCTAssertEqual(absolute.workingDirectory, "/tmp/wt")
    }

    func testResolveCommandNpxUvxAndNixFlake() throws {
        let npx = try DesktopPluginLogic.resolveCommand(
            sourceType: "npx_uvx",
            spec: makeSpec(command: "npx", args: ["--verbose"], packageSpec: "@modelcontextprotocol/server-filesystem"),
            bundleDir: nil,
            variables: [:]
        )
        XCTAssertEqual(npx.executable, "/usr/bin/env")
        XCTAssertEqual(npx.arguments, ["npx", "-y", "@modelcontextprotocol/server-filesystem", "--verbose"])

        let uvx = try DesktopPluginLogic.resolveCommand(
            sourceType: "npx_uvx",
            spec: makeSpec(command: "uvx", args: ["--port", "0"], packageSpec: "mcp-server-git"),
            bundleDir: nil,
            variables: [:]
        )
        XCTAssertEqual(uvx.arguments, ["uvx", "mcp-server-git", "--port", "0"])

        let flake = try DesktopPluginLogic.resolveCommand(
            sourceType: "nix_flake",
            spec: makeSpec(args: ["--workspace", "${WORKSPACE_PATH}"], flakeRef: "github:example/mcp-flake#server"),
            bundleDir: nil,
            variables: ["WORKSPACE_PATH": "/Users/dev/repo"]
        )
        XCTAssertEqual(flake.arguments, ["nix", "run", "github:example/mcp-flake#server", "--", "--workspace", "/Users/dev/repo"])
    }

    func testResolveCommandScriptedBundleDefaultsAndExplicitCommand() throws {
        let tmp = FileManager.default.temporaryDirectory
            .appendingPathComponent("vesper-plugin-test-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tmp, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tmp) }

        try Data("print('ok')\n".utf8).write(to: tmp.appendingPathComponent("server.py"))
        let pyResolved = try DesktopPluginLogic.resolveCommand(
            sourceType: "scripted_bundle",
            spec: makeSpec(args: ["--stdio"]),
            bundleDir: tmp,
            variables: [:]
        )
        XCTAssertEqual(pyResolved.executable, "/usr/bin/env")
        XCTAssertEqual(pyResolved.arguments, ["python3", "server.py", "--stdio"])
        XCTAssertEqual(pyResolved.workingDirectory, tmp.path)
    }

    func testComputeBundleSHA256MatchesCanonicalServerVector() {
        let spec = makeSpec(command: "node", args: ["server.js", "--port=8080"])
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
    }

    func testValidateBundleRelativePathAndClassifyWriteTool() {
        XCTAssertTrue(DesktopPluginLogic.validateBundleRelativePath("src/tools/index.ts"))
        XCTAssertFalse(DesktopPluginLogic.validateBundleRelativePath("../escape"))
        XCTAssertFalse(DesktopPluginLogic.validateBundleRelativePath("/etc/passwd"))
        XCTAssertFalse(DesktopPluginLogic.validateBundleRelativePath("dir\\file.js"))

        XCTAssertFalse(DesktopPluginLogic.classifyWriteTool(name: "delete_file", readOnlyHint: true))
        XCTAssertTrue(DesktopPluginLogic.classifyWriteTool(name: "get_status", readOnlyHint: false))
        XCTAssertFalse(DesktopPluginLogic.classifyWriteTool(name: "tail_logs", readOnlyHint: nil))
        XCTAssertTrue(DesktopPluginLogic.classifyWriteTool(name: "run_scene", readOnlyHint: nil))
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
        XCTAssertEqual(DesktopPluginLogic.reconnectBackoffSeconds(attempt: 5), 30)
        XCTAssertEqual(DesktopPluginLogic.reconnectBackoffSeconds(attempt: 99), 30)
    }
}
