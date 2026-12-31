import Foundation
import Testing
import VesperCore
@testable import VesperHost

@MainActor
@Suite("Background tasks tray")
struct WispTrayTests {
    @Test("Settings and list failures recover on a later refresh")
    func loadsStatus() async {
        let off = Self.client(enabled: false)
        #expect(await WispTray.load(off) == .off)
        let unreachable = Self.client(enabled: nil)
        #expect(await WispTray.load(unreachable) == .unavailable)
        let listUnavailable = Self.client(enabled: true, listStatus: 503)
        #expect(await WispTray.load(listUnavailable) == .enabled(nil))
        let recovered = Self.client(enabled: true)
        #expect(await WispTray.load(recovered) == .enabled([]))
    }

    @Test("The quick composer opens the tasks URL and falls back to Background Tasks Settings")
    func opensComposer() {
        var attempts: [URL] = []
        var settingsPaths: [String] = []
        WispTray.openComposer(openURL: { attempts.append($0); return true }, openSettings: { settingsPaths.append($0) })
        #expect(attempts.map(\.absoluteString) == ["vesper://tasks/new"])
        #expect(settingsPaths.isEmpty)
        WispTray.openComposer(openURL: { attempts.append($0); return false }, openSettings: { settingsPaths.append($0) })
        #expect(attempts.map(\.absoluteString) == ["vesper://tasks/new", "vesper://tasks/new"])
        #expect(settingsPaths == ["/settings/tasks"])
    }

    @Test("The existing shortcut keeps its key and the Background Tasks menu remains usable after a collision")
    func detectsShortcutCollisionAndRecovers() {
        let shortcuts = GlobalShortcuts()
        shortcuts.enabledBySystem = false
        var settings = NativeSettings()
        settings.quickCapture.enabled = true
        settings.quickCapture.shortcut = "Shift+Alt+CommandOrControl+W"
        #expect(shortcuts.apply(settings).isEmpty)
        shortcuts.setWispEnabled(true, settings: settings)
        let errors = shortcuts.apply(settings)
        #expect(errors[.quickCapture] == nil)
        #expect(shortcuts.wispError?.contains("Quick Capture") == true)
        let items = WispTray.enabled([]).items(limit: 5, shortcutError: shortcuts.wispError)
        #expect(items.contains {
            if case .item("Delegate a Task…", .openHref, true, nil) = $0 { return true }
            return false
        })
        shortcuts.setWispEnabled(false, settings: settings)
        #expect(shortcuts.wispError == nil)
        settings.quickCapture.enabled = false
        shortcuts.setWispEnabled(true, settings: settings)
        #expect(shortcuts.apply(settings).isEmpty)
        #expect(shortcuts.wispError == nil)
    }

    private static func client(enabled: Bool?, listStatus: Int = 200) -> APIClient {
        APIClient(baseURL: URL(string: "http://localhost:8080")!, sessionToken: "test") { request in
            let url = try #require(request.url)
            #expect(request.httpMethod == "GET")
            let status: Int
            let body: String
            switch url.path {
            case "/api/v1/persona-tasks/settings":
                status = enabled == nil ? 503 : 200
                body = enabled.map { #"{"enabled":\#($0),"auto_release":false,"revision":1}"# } ?? "{}"
            case "/api/v1/persona-tasks":
                #expect(enabled == true)
                status = listStatus
                body = #"{"tasks":[]}"#
            default:
                Issue.record("Unexpected request: \(url.path)")
                status = 404
                body = "{}"
            }
            return (Data(body.utf8), try #require(HTTPURLResponse(url: url, statusCode: status,
                                                                httpVersion: nil, headerFields: nil)))
        }
    }
}
