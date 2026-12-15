import AppKit
import Testing
import VesperCore
@testable import Vesper

@MainActor
@Suite("Chat window chrome")
struct ChatUnifiedToolbarTests {
    @Test func teardownOnlyClearsItsOwnConversation() {
        let first = ShellState()
        let second = ShellState()
        let previous = NSView()
        let current = NSView()
        first.chatToolbar.install(previous)
        first.chatToolbar.install(current)
        first.chatToolbar.remove(previous)
        #expect(first.chatToolbar.view === current)
        #expect(second.chatToolbar.view == nil)
        first.chatToolbar.remove(current)
        #expect(first.chatToolbar.view == nil)
    }

    @Test func onlyDockedChatWorkbenchUsesRegularWidth() {
        let shell = ShellState()
        let turn = InspectorTab(id: ChatInspectorLogic.turnTabId, label: "Workbench", icon: "files", kind: .native, width: .wide)
        let design = InspectorTab(id: "design", label: "Design", icon: "files", kind: .native, width: .wide)
        #expect(shell.dockedWidth(for: turn) == .wide)
        shell.nativeArea = .chat
        #expect(InspectorLogic.thickness(for: shell.dockedWidth(for: turn)).preferred == 360)
        #expect(shell.dockedWidth(for: design) == .wide)
    }

    @Test(arguments: [false, true])
    func historyPromotesComposeOnlyWhenAvailable(disabled: Bool) {
        var input = ChatNav.Input()
        input.newChatDisabled = disabled
        let nav = ChatNav.model(input)
        let actions = SidebarView.headerActions(in: nav)
        #expect(actions.filter { $0.id == ChatNav.newChatAction }.count == (disabled ? 0 : 1))
        #expect(actions.contains { $0.id == ChatNav.viewAction })
        let remaining = nav.sections.flatMap { SidebarView.sectionActions($0, in: nav) }
        #expect(!remaining.contains { $0.id == ChatNav.newChatAction })
    }
}
