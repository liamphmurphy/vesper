import XCTest
@testable import VesperCore

final class BridgeProtocolTests: XCTestCase {
    /// <repo>/protocol/native-bridge, found from this file's path.
    static var fixtureDir: URL {
        URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("protocol/native-bridge")
    }

    private func entries(_ name: String) throws -> [Any] {
        let data = try Data(contentsOf: Self.fixtureDir.appendingPathComponent(name))
        return try XCTUnwrap(try JSONSerialization.jsonObject(with: data) as? [Any])
    }

    func testEveryCommandFixtureRoundTrips() throws {
        let all = try entries("native-commands.json")
        XCTAssertGreaterThanOrEqual(all.count, 10)
        for entry in all {
            let data = try JSONSerialization.data(withJSONObject: entry)
            let cmd = try JSONDecoder().decode(NativeCommand.self, from: data)
            let out = try JSONSerialization.jsonObject(with: JSONEncoder().encode(cmd))
            XCTAssertEqual(out as? NSDictionary, entry as? NSDictionary, "\(entry)")
        }
    }

    func testFilterAndAppearanceCommandsEncode() throws {
        let filter = try NativeCommand.navFilter(navigatorId: "work", filterId: "space", value: "VES", checked: true).jsonString()
        XCTAssertTrue(filter.contains("\"type\":\"nav.filter\""))
        XCTAssertTrue(filter.contains("\"checked\":true"))
        let appearance = try NativeCommand.appearance(accent: "#0A84FF", mode: .dark).jsonString()
        XCTAssertTrue(appearance.contains("\"accent\":\"#0A84FF\""))
        XCTAssertTrue(appearance.contains("\"mode\":\"dark\""))
        XCTAssertFalse(appearance.contains("themePref"))
        XCTAssertFalse(appearance.contains("settingsJson"))

        let synced = try NativeCommand.appearance(
            accent: "#0A84FF",
            mode: .dark,
            themePref: .dark,
            settingsJson: #"{"version":1,"palette":"nord"}"#
        ).jsonString()
        XCTAssertTrue(synced.contains("\"themePref\":\"dark\""))
        XCTAssertTrue(synced.contains("\"settingsJson\":"))
    }

    func testReplyEncodesNullSelection() throws {
        let json = try NativeCommand.reply(requestId: "a", ok: true, selectedId: .some(nil)).jsonString()
        XCTAssertTrue(json.contains("\"selectedId\":null"))
        XCTAssertFalse(try NativeCommand.reply(requestId: "a", ok: true).jsonString().contains("selectedId"))
    }

    func testInspectorCommandsEncode() throws {
        let vis = try NativeCommand.inspectorVisibility(open: false).jsonString()
        XCTAssertTrue(vis.contains("\"type\":\"inspector.visibility\""))
        XCTAssertTrue(vis.contains("\"open\":false"))

        let tab = try NativeCommand.inspectorSelectTab(tabId: "chat").jsonString()
        XCTAssertTrue(tab.contains("\"type\":\"inspector.selectTab\""))
        XCTAssertTrue(tab.contains("\"tabId\":\"chat\""))

        let act = try NativeCommand.inspectorAction(tabId: "properties", actionId: "labels", itemId: "l1", menuItemId: "toggle:l1").jsonString()
        XCTAssertTrue(act.contains("\"type\":\"inspector.action\""))
        XCTAssertTrue(act.contains("\"menuItemId\":\"toggle:l1\""))

        let change = try NativeCommand.inspectorChange(tabId: "properties", fieldId: "status", value: "done").jsonString()
        XCTAssertTrue(change.contains("\"type\":\"inspector.change\""))

        let toggle = try NativeCommand.inspectorToggle(tabId: "properties", fieldId: "mockup", checked: true).jsonString()
        XCTAssertTrue(toggle.contains("\"type\":\"inspector.toggle\""))

        let ctx = try NativeCommand.companionContext(CompanionContext(
            path: "/spaces/s1"
        )).jsonString()
        XCTAssertTrue(ctx.contains("\"type\":\"companion.context\""))
        XCTAssertTrue(ctx.contains("\"path\":\"\\/spaces\\/s1\"") || ctx.contains("\"path\":\"/spaces/s1\""))

        let emptyPanelCtx = try NativeCommand.panelContext(InspectorPanelContext(active: nil, keepKeys: [])).jsonString()
        XCTAssertTrue(emptyPanelCtx.contains("\"type\":\"panel.context\""))
        XCTAssertTrue(emptyPanelCtx.contains("\"active\":null"))

        let panelEvt = try NativeCommand.panelEvent(tabId: "code", event: "fullscreen", payloadJson: "{}").jsonString()
        XCTAssertTrue(panelEvt.contains("\"type\":\"panel.event\""))
        XCTAssertTrue(panelEvt.contains("\"tabId\":\"code\""))
    }

    func testNativeChromeOverlayCommandsEncode() throws {
        let replyValue = try NativeCommand.reply(requestId: "r6", ok: true, value: .some("Overview v2")).jsonString()
        XCTAssertTrue(replyValue.contains("\"value\":\"Overview v2\""))
        XCTAssertFalse(replyValue.contains("selectedId"))

        let toastEvt = try NativeCommand.toastEvent(id: "toast-1", event: .action).jsonString()
        XCTAssertTrue(toastEvt.contains("\"type\":\"toast.event\""))
        XCTAssertTrue(toastEvt.contains("\"event\":\"action\""))

        let paletteOpen = try NativeCommand.paletteOpen(request: CommandPaletteRequest(
            path: "/tickets/VES-412", scope: .page, query: "tests"
        )).jsonString()
        XCTAssertTrue(paletteOpen.contains("\"type\":\"palette.open\""))
        XCTAssertTrue(paletteOpen.contains("\"scope\":\"page\""))
    }
}

