import AppKit
import Testing
import VesperCore
@testable import VesperHost

@MainActor
@Suite("MenuBarController")
struct MenuBarControllerTests {
    @Test("loads all three Dusk Prism tray icons as 22x22 macOS template images")
    func loadsAllTrayTemplateIcons() {
        for name in ["trayTemplate", "trayStartingTemplate", "trayErrorTemplate"] {
            let image = MenuBarController.loadIcon(name)
            #expect(image != nil, "expected \(name) to load from macos/Resources/tray")
            #expect(image?.isTemplate == true, "expected \(name) to be a template image")
            #expect(image?.size == NSSize(width: 22, height: 22))
        }
    }

    @Test("render shows top-right attention dot without any numeric title in the menu bar")
    func renderUsesAttentionDotWithoutNumericTitle() {
        let controller = MenuBarController { _ in }
        controller.ensure()
        defer { controller.destroy() }

        let running = StackHealth(phase: .running, title: "Vesper is running")
        let error = StackHealth(phase: .error, title: "Stack error")

        // Idle: no title, no dot.
        controller.render(TrayMenuInput(health: running), count: 0, showBadge: true)
        #expect(controller.statusItemForTesting?.button?.title == "")
        #expect(controller.statusItemForTesting?.button?.attributedTitle.string == "")
        #expect(!controller.showsAttentionDotForTesting)

        // Needs-you items present: still no numeric title, attention dot visible.
        controller.render(TrayMenuInput(health: running), count: 7, showBadge: true)
        #expect(controller.statusItemForTesting?.button?.title == "")
        #expect(controller.statusItemForTesting?.button?.attributedTitle.string == "")
        #expect(controller.showsAttentionDotForTesting)

        // Badge disabled in settings: no dot while healthy.
        controller.render(TrayMenuInput(health: running), count: 7, showBadge: false)
        #expect(!controller.showsAttentionDotForTesting)

        // Stack error: dot always visible even when badge setting is off and count is 0.
        controller.render(TrayMenuInput(health: error), count: 0, showBadge: false)
        #expect(controller.statusItemForTesting?.button?.title == "")
        #expect(controller.showsAttentionDotForTesting)
    }

    @Test("Wisps section preserves Needs you and opens the composer or an errand’s chat")
    func wispMenuActions() throws {
        _ = NSApplication.shared
        var opened: [String] = []
        let controller = MenuBarController {
            if case .openHref(let path) = $0 { opened.append(path) }
        }
        controller.ensure()
        defer { controller.destroy() }
        let menu = try #require(controller.statusItemForTesting?.menu)
        let input = TrayMenuInput(health: StackHealth(phase: .running, title: "Vesper is running"), maxPerSection: 1)
        let chat = try #require(UUID(uuidString: "889D0F68-9263-4E42-A59E-3D82DC1DB650"))
        controller.render(input, count: 0, showBadge: true, wisps: .enabled([
            .init(title: "Watch CI", status: "waiting_wake", chatID: chat),
            .init(title: "Check Calendar", status: "paused_user", chatID: UUID()),
        ]))
        controller.menuNeedsUpdate(menu)
        let header = try #require(menu.items.firstIndex { $0.title == "Wisps" })
        #expect(menu.items[..<header].contains { $0.title == "Nothing needs you" })
        let row = try #require(menu.items.firstIndex { $0.title == "Watch CI · Watching" })
        #expect(menu.items.allSatisfy { !$0.title.contains("Check Calendar") })
        menu.performActionForItem(at: row)
        let draft = try #require(menu.items.firstIndex { $0.title == "Draft a Wisp…" })
        #expect(menu.items[draft].keyEquivalent == "w")
        #expect(menu.items[draft].keyEquivalentModifierMask == [.command, .shift])
        menu.performActionForItem(at: draft)
        #expect(opened == ["/chat/889d0f68-9263-4e42-a59e-3d82dc1db650", "vesper://wisps/new"])

        controller.render(input, count: 0, showBadge: true, wisps: .off)
        controller.menuNeedsUpdate(menu)
        #expect(menu.items.contains { $0.title == "Wisps are off" })
        #expect(menu.items.contains { $0.title == "Wisps Settings…" && $0.isEnabled })
        #expect(menu.items.allSatisfy { $0.title != "Draft a Wisp…" })
    }

    @Test("The Wisp flame is a template and stack errors keep their own icon and attention dot")
    func wispTemplateRespectsStackStatus() throws {
        let controller = MenuBarController { _ in }
        controller.ensure()
        defer { controller.destroy() }
        let button = try #require(controller.statusItemForTesting?.button)
        let running = TrayMenuInput(health: StackHealth(phase: .running, title: "Vesper is running"))
        let error = TrayMenuInput(health: StackHealth(phase: .error, title: "Stack error"))

        controller.render(running, count: 0, showBadge: true, wisps: .off)
        let prism = try #require(button.image)
        controller.render(running, count: 1, showBadge: true, wisps: .enabled([]))
        let flame = try #require(button.image)
        #expect(flame !== prism)
        #expect(flame.isTemplate)
        #expect(controller.showsAttentionDotForTesting)
        #expect(button.toolTip?.contains("No standing errands") == true)
        controller.render(error, count: 0, showBadge: false, wisps: .enabled([]))
        #expect(button.image !== flame)
        #expect(controller.showsAttentionDotForTesting)
        controller.render(running, count: 0, showBadge: true, wisps: .unavailable)
        #expect(button.image === prism)
        #expect(button.toolTip?.contains("Wisps status unavailable") == true)
    }
}
