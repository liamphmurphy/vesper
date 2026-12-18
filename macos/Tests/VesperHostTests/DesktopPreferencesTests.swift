import Foundation
import Testing
import VesperCore
@testable import VesperHost

@MainActor
struct DesktopPreferencesTests {
    @Test func patchesPreserveOtherSectionsAndSurviveRestart() throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: directory) }
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let file = ConfigFile.url(dataDirectory: directory)
        try Data(#"{"unrelated": 17, "native":{"tray":{"enabled":false}}}"#.utf8).write(to: file)
        let store = SettingsStore(dataDirectory: directory)
        for change: [String: Any] in [
            ["notifications": ["quietHours": ["start": "20:15"]]],
            ["notifications": ["kinds": ["approval": false, "run_failed": false, "run_completed": false,
                                          "plan_failed": false, "plan_finished": false, "wiki": false]]],
            ["stack": ["runnerSlots": 6]],
            ["appearance": ["mode":"light","chatAvatarSize":"large"]],
            ["tabs": ["layout": "compact"]],
            ["touchId": ["enabled": true]],
            ["touchId": ["scopes": ["push_requests": false]]],
            ["workspaces": ["editor": ["command": "nvim"]]],
            ["workspaces": ["editor": ["command": "invalid;command"]]],
        ] {
            try DesktopPreferences.apply(change, store: store, services: nil)
        }
        let saved = SettingsStore(dataDirectory: directory).settings
        #expect(saved == store.settings)
        #expect(saved.tray.enabled == false)
        #expect(saved.notifications.quietHours.start == "20:15")
        #expect(saved.notifications.kinds["approval"] == false)
        #expect(saved.notifications.kinds["question"] == true)
        for key in ["run_failed", "run_completed", "plan_failed", "plan_finished", "wiki"] {
            #expect(saved.notifications.kinds[key] == false)
        }
        #expect(saved.stack.runnerSlots == 6)
        #expect(saved.tabs.layout == .compact)
        #expect(saved.appearance?.mode == .light)
        #expect(saved.appearance?.chatAvatarSize == .large)
        #expect(saved.touchId.enabled)
        #expect(!saved.touchId.isOn(.pushRequests))
        #expect(saved.touchId.isOn(.runApprovals))
        #expect(saved.workspaces.editor.command == "nvim")
        #expect(ConfigFile.readDictionary(at: file)["unrelated"] as? Int == 17)
    }

    @Test func gpuiEditorKeysResolveToNativePanes() {
        let panes: [SettingsPane] = [
            .appearance, .memory, .promptTemplates, .personas, .secrets, .connectors, .mail,
            .calendar, .messagingBridge, .repositories, .workspace, .localModels, .runners,
            .spaces, .general, .backups
        ]
        #expect(panes.map(\.rawValue) == [
            "appearance", "memory", "prompt-templates", "personas", "secrets", "connectors", "mail",
            "calendar", "messaging-bridge", "repositories", "workspace", "local-models", "runners",
            "spaces", "general", "backups"
        ])
    }

    @Test func focusedDestinationsKeepTheirPayload() throws {
        let runnerDest = try #require(SettingsRouteResolver.resolve("/settings/runner?run_id=sample-run"))
        if case .pane(let pane, _, _, _, _, _, _, let runnerRunId) = runnerDest {
            #expect(pane == .runners)
            #expect(runnerRunId == "sample-run")
        } else {
            Issue.record("Expected runner pane destination")
        }

        let mediaDest = try #require(SettingsRouteResolver.resolve("/settings?section=workspace#media"))
        if case .pane(let pane, _, _, _, _, _, let anchor, let runnerRunId) = mediaDest {
            #expect(pane == .workspace)
            #expect(anchor == "media")
            #expect(runnerRunId == nil)
        } else {
            Issue.record("Expected workspace media destination")
        }
    }

    @Test func instanceMigrateBridgeValidatesURLsAndReportsStatusOverIPC() throws {
        #expect(InstanceMigrateBridge.normalizedRemoteURL("https://vesper.tailnet.ts.net/")?.absoluteString == "https://vesper.tailnet.ts.net")
        #expect(InstanceMigrateBridge.normalizedRemoteURL("http://127.0.0.1:8080")?.absoluteString == "http://127.0.0.1:8080")
        #expect(InstanceMigrateBridge.normalizedRemoteURL("http://example.com") == nil)
        #expect(InstanceMigrateBridge.normalizedRemoteURL("https://user:pass@example.com") == nil)

        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: dir) }
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)

        var events: [[String: Any]] = []
        let bridge = InstanceMigrateBridge()
        bridge.handleIPC(["op": "status"], dataDirectory: dir, services: nil) { events.append($0) }
        let ev = try #require(events.last?["migrateEvent"] as? [String: Any])
        #expect(ev["stage"] as? String == "idle")
        #expect(ev["hasCheckpoint"] as? Bool == false)
    }
}
