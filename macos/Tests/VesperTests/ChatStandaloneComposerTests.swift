import SwiftUI
import Testing
import VesperCore
@testable import Vesper

@MainActor
@Suite("Standalone chat composer")
struct ChatStandaloneComposerTests {
    @Test("The standalone card gives live activity and Stop to the dock")
    func liveDock() {
        let card = ChatComposerPresentation(inline: false, docked: false, hasLivePlan: true)
        #expect(card.standalone)
        #expect(card.maxWidth == 768)
        #expect(card.minHeight == 113)
        #expect(card.cornerRadius == 17)
        #expect(!card.showsLiveBars)
        #expect(!card.showsStop(isRunning: true, hasContent: false))
        #expect(!card.showsStop(isRunning: true, hasContent: true))
    }

    @Test("The dock owns Stop even before plan data arrives")
    func withoutPlan() {
        let card = ChatComposerPresentation(inline: false, docked: false, hasLivePlan: false)
        #expect(!card.showsStop(isRunning: true, hasContent: false))
        #expect(!card.showsStop(isRunning: false, hasContent: false))
        #expect(!card.showsStop(isRunning: true, hasContent: true))
    }

    @Test("Inline and docked composers retain their own live bars and Stop")
    func embedded() {
        for card in [
            ChatComposerPresentation(inline: true, docked: false, hasLivePlan: true),
            ChatComposerPresentation(inline: false, docked: true, hasLivePlan: true),
            ChatComposerPresentation(inline: true, docked: true, hasLivePlan: true)
        ] {
            #expect(!card.standalone)
            #expect(card.showsLiveBars)
            #expect(card.showsStop(isRunning: true, hasContent: false))
            #expect(!card.showsStop(isRunning: true, hasContent: true))
            #expect(card.minHeight == nil)
            #expect(card.cornerRadius == 15)
        }
    }

    @Test("One-shot Steer preserves the selected mode for the next submission")
    func steerOnce() {
        var selected = ChatSendMode.queue
        var submissions: [ChatSendMode] = []
        let controls = ChatRunningSendControls(
            selection: Binding(get: { selected }, set: { selected = $0 }),
            resolvedMode: .queue, supportsSteer: true, hasCommand: false,
            canSubmit: true, isSending: false, submit: { submissions.append(selected) }
        )
        #expect(controls.showsSteer)
        controls.steerOnce()
        controls.submit()
        #expect(submissions == [.steer, .queue])
    }

    @Test("The shortcut never redirects an unsupported harness or overrides a command")
    func steerAvailability() {
        for (supported, command, mode) in [
            (false, false, ChatSendMode.queue),
            (true, true, .aside),
            (true, false, .steer)
        ] {
            let controls = ChatRunningSendControls(
                selection: .constant(mode), resolvedMode: mode,
                supportsSteer: supported, hasCommand: command,
                canSubmit: true, isSending: false, submit: { Issue.record("Unexpected send") }
            )
            #expect(!controls.showsSteer)
            controls.steerOnce()
        }
    }
}
