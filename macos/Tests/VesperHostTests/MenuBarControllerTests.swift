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
}
