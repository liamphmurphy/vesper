import AppKit
import Testing
import VesperCore
@testable import Vesper

@MainActor
@Suite("Main window toolbars are independent")
struct ToolbarFamilyTests {
    @Test("Changing one window's page keeps the other window's buttons and action target")
    func editsStayInTheirWindow() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: dir) }
        let app = AppModel(dataDirectory: dir, stack: nil, devConnection: nil)
        let a = app.makeTab(kind: .vesper, path: "/home")
        let b = app.makeTab(kind: .vesper, path: "/home")
        let first = app.makeWindow(tabs: [a])
        let second = app.makeWindow(tabs: [b])
        defer { first.window?.close(); second.window?.close() }
        let firstBar = try #require((first.window?.contentViewController as? WindowRootController)?.toolbar)
        let secondBar = try #require((second.window?.contentViewController as? WindowRootController)?.toolbar)
        #expect(firstBar.view !== secondBar.view)
        let menu = MenuItem(id: "recent", label: "Recent")
        let open = ShellToolbarItem(id: "open", label: "Open", kind: .menu, menu: [menu], placement: .leading)
        let save = ShellToolbarItem(id: "save", label: "Save", kind: .button)
        let pinned = ShellToolbarItem(id: "pin", label: "Pinned", kind: .toggle, on: true)
        let disabled = ShellToolbarItem(id: "delete", label: "Delete", kind: .button, disabled: true)
        a.state.native = NativeChrome(toolbarItems: [save, pinned])
        b.state.native = NativeChrome(titleMenu: [menu], toolbarItems: [save, open, pinned, disabled])
        #expect(firstBar.pageItems == [save, pinned])
        a.state.native = NativeChrome()
        #expect(firstBar.pageItems.isEmpty)
        #expect(secondBar.pageItems == [open, save, pinned, disabled])
        #expect(secondBar.titleMenu == [menu])

        let host = try #require(b.children.compactMap { $0 as? NativeScreenHostController }.first)
        var received: [NativeCommand] = []
        host.context.onCommand = { received.append($0) }
        secondBar.perform(save)
        secondBar.perform(open, choice: menu.id)
        secondBar.perform(pinned)
        secondBar.perform(disabled)
        secondBar.performTitleAction(menu.id)
        #expect(received == [
            .toolbarAction(itemId: "save"),
            .toolbarAction(itemId: "open", menuItemId: "recent"),
            .toolbarAction(itemId: "pin"),
            .titleAction(menuItemId: "recent"),
        ])
    }
}
