import Foundation
import Testing
import VesperCore
@testable import VesperHost

/// Scripted bundles launch with the bundle directory as their working directory,
/// so every RPC that can spawn one must put the bundle on disk first. Each test
/// starts from a fresh runner and an empty plugins root: the state after the Mac
/// app relaunches, or the first time this Mac sees a bundle version.
@Suite("Desktop plugin bundle launch")
struct DesktopPluginBundleLaunchTests {
    /// A newline-delimited JSON-RPC MCP server in POSIX sh. The runner launches it
    /// as `/bin/sh server.sh`, a relative path, so it only starts when the bundle
    /// directory exists and is the working directory. It answers in order, holding
    /// its `tools/list` reply for `toolsListDelay` seconds.
    private static func serverScript(toolsListDelay: Int = 0) -> String {
        #"""
        while IFS= read -r line; do
          id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
          [ -z "$id" ] && continue
          case "$line" in
            *tools*list*) sleep \#(toolsListDelay); result='{"tools":[{"name":"ping","description":"Replies pong","inputSchema":{"type":"object"}}]}' ;;
            *tools*call*) result='{"content":[{"type":"text","text":"pong"}],"isError":false}' ;;
            *) result='{"protocolVersion":"2024-11-05","capabilities":{},"serverInfo":{"name":"fake","version":"0"}}' ;;
          esac
          printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$result"
        done
        """#
    }

    private static let spec = DesktopPluginLaunchSpec(command: "/bin/sh", args: ["server.sh"])
    private static let connectorId = "0193a8f2-7c1e-7d4b-9a2f-5e6d7c8b9a01"

    private static func bundleSha(script: String = serverScript()) -> String {
        wbDesktopPluginComputeBundleSha256(spec: spec.wbSpec, files: ["server.sh": script])
    }

    private static func bundlePayload(
        script: String = serverScript(),
        _ extra: [String: JSONValue] = [:]
    ) -> JSONValue {
        var payload: [String: JSONValue] = [
            "source_type": .string("scripted_bundle"),
            "launch_spec": .object([
                "command": .string(spec.command),
                "args": .array(spec.args.map(JSONValue.string)),
            ]),
            "bundle_sha256": .string(bundleSha(script: script)),
            "bundle_files": .object(["server.sh": .string(script)]),
        ]
        payload.merge(extra) { _, new in new }
        return .object(payload)
    }

    private static func callPingPayload(script: String = serverScript()) -> JSONValue {
        bundlePayload(script: script, [
            "connector_id": .string(connectorId),
            "tool": .string("ping"),
            "arguments": .object([:]),
        ])
    }

    private static func firstText(_ result: JSONValue) -> String? {
        guard case .array(let content) = result["content"] else { return nil }
        return content.first?["text"]?.stringValue
    }

    private static func toolNames(_ result: JSONValue) -> [String] {
        guard case .array(let tools) = result["tools"] else { return [] }
        return tools.compactMap { $0["name"]?.stringValue }
    }

    private static func makePluginsRoot() throws -> URL {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("desktop-plugin-bundle-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        return root
    }

    @Test("an unsaved-spec probe writes the bundle before launching, then deletes its throwaway copy")
    func ephemeralProbeWritesAndCleansUpBundle() async throws {
        let root = try Self.makePluginsRoot()
        defer { try? FileManager.default.removeItem(at: root) }
        let runner = ManagedPluginProcessRunner(pluginsRootDir: root)

        let result = try await runner.handleRpc(
            method: "plugin.probe",
            payload: Self.bundlePayload(),
            worktreePaths: [:]
        )
        await runner.stopAll()

        #expect(Self.toolNames(result) == ["ping"])
        let leftovers = try FileManager.default.contentsOfDirectory(atPath: root.path)
        #expect(leftovers.isEmpty, "ephemeral bundle copies should be removed after the probe: \(leftovers)")
    }

    @Test("a health probe for a saved connector writes its bundle where later launches look for it")
    func connectorProbeWritesPersistentBundle() async throws {
        let root = try Self.makePluginsRoot()
        defer { try? FileManager.default.removeItem(at: root) }
        let runner = ManagedPluginProcessRunner(pluginsRootDir: root)

        let result = try await runner.handleRpc(
            method: "plugin.probe",
            payload: Self.bundlePayload(["connector_id": .string(Self.connectorId)]),
            worktreePaths: [:]
        )
        await runner.stopAll()

        #expect(Self.toolNames(result) == ["ping"])
        let script = root
            .appendingPathComponent(Self.connectorId, isDirectory: true)
            .appendingPathComponent(Self.bundleSha(), isDirectory: true)
            .appendingPathComponent("server.sh")
        #expect(FileManager.default.fileExists(atPath: script.path))
    }

    @Test("the first tool call after a relaunch writes a missing bundle and runs")
    func callToolWritesMissingBundle() async throws {
        let root = try Self.makePluginsRoot()
        defer { try? FileManager.default.removeItem(at: root) }
        let runner = ManagedPluginProcessRunner(pluginsRootDir: root)

        let result = try await runner.handleRpc(
            method: "plugin.call_tool",
            payload: Self.callPingPayload(),
            worktreePaths: [:]
        )
        await runner.stopAll()

        #expect(Self.firstText(result) == "pong")
    }

    @Test("a health probe doesn't stop a process a tool call picked up while it was listing tools")
    func probeLeavesAdoptedProcessRunning() async throws {
        let root = try Self.makePluginsRoot()
        defer { try? FileManager.default.removeItem(at: root) }
        let runner = ManagedPluginProcessRunner(pluginsRootDir: root)
        let script = Self.serverScript(toolsListDelay: 1)

        let probe = Task {
            try await runner.handleRpc(
                method: "plugin.probe",
                payload: Self.bundlePayload(script: script, ["connector_id": .string(Self.connectorId)]),
                worktreePaths: [:]
            )
        }
        // Once the probe's process is up it sends tools/list, which the server
        // holds for a second; the tool call lands on that same process meanwhile.
        for _ in 0..<500 {
            let state = await runner.allStates().first { $0.connectorId == Self.connectorId }?.state
            if state == "running" { break }
            try await Task.sleep(for: .milliseconds(10))
        }
        try await Task.sleep(for: .milliseconds(300))
        let called = try await runner.handleRpc(
            method: "plugin.call_tool",
            payload: Self.callPingPayload(script: script),
            worktreePaths: [:]
        )
        let probed = try await probe.value
        await runner.stopAll()

        #expect(Self.toolNames(probed) == ["ping"])
        #expect(Self.firstText(called) == "pong")
    }

    @Test("a restart after a relaunch writes a missing bundle and comes up running")
    func restartWritesMissingBundle() async throws {
        let root = try Self.makePluginsRoot()
        defer { try? FileManager.default.removeItem(at: root) }
        let runner = ManagedPluginProcessRunner(pluginsRootDir: root)

        let result = try await runner.handleRpc(
            method: "plugin.restart",
            payload: Self.bundlePayload(["connector_id": .string(Self.connectorId)]),
            worktreePaths: [:]
        )
        await runner.stopAll()

        #expect(result["state"]?.stringValue == "running")
    }
}
