import AppKit
import SwiftUI
import Testing
@testable import Vesper

@MainActor
@Suite("CommandPaletteSearchField")
struct CommandPaletteSearchFieldTests {
    private func makeCoordinator(
        text: String = "hello",
        onAction: @escaping (CommandPaletteFieldAction) -> Bool
    ) -> (CommandPaletteSearchField.Coordinator, NSTextField, NSTextView) {
        var backing = text
        let binding = Binding(get: { backing }, set: { backing = $0 })
        let representable = CommandPaletteSearchField(
            text: binding,
            placeholder: "Search…",
            textColor: .labelColor,
            placeholderColor: .placeholderTextColor,
            focusTick: 0,
            onAction: onAction
        )
        let coordinator = representable.makeCoordinator()
        let field = NSTextField(string: text)
        let textView = NSTextView()
        textView.string = text
        textView.setSelectedRange(NSRange(location: (text as NSString).length, length: 0))
        return (coordinator, field, textView)
    }

    @Test("moveLeft returns false when no chat is expanded so AppKit can move the caret left")
    func moveLeftDoesNotTrapCaretWhenNoChatCollapsed() {
        var received: [CommandPaletteFieldAction] = []
        let (coordinator, field, textView) = makeCoordinator(text: "typo") { action in
            received.append(action)
            return false
        }

        let consumed = coordinator.control(field, textView: textView, doCommandBy: #selector(NSResponder.moveLeft(_:)))
        #expect(!consumed)
        #expect(received.count == 1)
        if case .collapseLeft = received[0] {
            // expected
        } else {
            Issue.record("Expected .collapseLeft action")
        }
    }

    @Test("moveLeft returns true when collapsing an expanded chat")
    func moveLeftConsumesEventWhenCollapsingExpandedChat() {
        var expanded = true
        let (coordinator, field, textView) = makeCoordinator(text: "chat") { action in
            if case .collapseLeft = action, expanded {
                expanded = false
                return true
            }
            return false
        }

        let first = coordinator.control(field, textView: textView, doCommandBy: #selector(NSResponder.moveLeft(_:)))
        #expect(first)
        #expect(!expanded)

        // Pressing ← again now that no chat is expanded must fall through to AppKit caret movement.
        let second = coordinator.control(field, textView: textView, doCommandBy: #selector(NSResponder.moveLeft(_:)))
        #expect(!second)
    }

    @Test("moveLeft mid-string never invokes collapseLeft and lets AppKit move the caret")
    func moveLeftMidStringBypassesAction() {
        var invoked = false
        let (coordinator, field, textView) = makeCoordinator(text: "hello") { _ in
            invoked = true
            return true
        }
        textView.setSelectedRange(NSRange(location: 2, length: 0))

        let consumed = coordinator.control(field, textView: textView, doCommandBy: #selector(NSResponder.moveLeft(_:)))
        #expect(!consumed)
        #expect(!invoked)
    }

    @Test("moveRight and deleteBackward on empty respect action consumption result")
    func moveRightAndBackspaceRespectConsumptionResult() {
        var shouldConsume = false
        let (coordinator, field, textView) = makeCoordinator(text: "") { _ in
            shouldConsume
        }

        #expect(!coordinator.control(field, textView: textView, doCommandBy: #selector(NSResponder.moveRight(_:))))
        #expect(!coordinator.control(field, textView: textView, doCommandBy: #selector(NSResponder.deleteBackward(_:))))

        shouldConsume = true
        #expect(coordinator.control(field, textView: textView, doCommandBy: #selector(NSResponder.moveRight(_:))))
        #expect(coordinator.control(field, textView: textView, doCommandBy: #selector(NSResponder.deleteBackward(_:))))
    }
}
