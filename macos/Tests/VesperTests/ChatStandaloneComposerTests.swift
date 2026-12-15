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
            #expect(card.contextControlGroup == .leadingPicker)
            #expect(card.showsLiveBars)
            #expect(card.showsStop(isRunning: true, hasContent: false))
            #expect(!card.showsStop(isRunning: true, hasContent: true))
            #expect(card.minHeight == nil)
            #expect(card.cornerRadius == 15)
        }
    }

    @Test("Usage, model and repo stay right-aligned before voice and submit", arguments: [36.0, 188.0])
    func controlRows(submitWidth: Double) {
        typealias Item = ChatComposerControlsLayoutLogic.Item
        let card = ChatComposerPresentation(inline: false, docked: false, hasLivePlan: false)
        let items = [
            Item(group: .leadingPicker, width: 32, height: 36),
            Item(group: .leadingPicker, width: 80, height: 36),
            Item(group: card.contextControlGroup, width: 32, height: 36),
            Item(group: card.contextControlGroup, width: 140, height: 36),
            Item(group: card.contextControlGroup, width: 90, height: 36),
            Item(group: .trailingAction, width: 32, height: 36),
            Item(group: .trailingAction, width: 32, height: 36),
            Item(group: .trailingAction, width: submitWidth, height: 36)
        ]
        for width in [736.0, 300.0] {
            let frames = ccChatComposerControlsLayout(
                items: items, availableWidth: width, spacing: 6, rowSpacing: 6, minGap: 8
            ).frames
            #expect(frames[0].x == 0)
            #expect(frames[1].x == frames[0].maxX + 6)
            #expect(frames[7].maxX == width)
            if width == 736 {
                #expect(frames[2].x > frames[1].maxX + 6)
                #expect(frames[7].y == frames[0].y)
                #expect(frames[5].x == frames[4].maxX + 6)
            } else {
                #expect(frames[2].y > frames[1].maxY)
                #expect(frames[4].maxX == width)
                #expect(frames[5].y > frames[4].maxY)
            }
            for index in [2, 3, 5, 6] {
                #expect(frames[index + 1].x == frames[index].maxX + 6)
                #expect(frames[index + 1].y == frames[index].y)
            }
        }
    }

    @Test("The model pill prefers the selected model and falls back to the session before discovery")
    func modelLabel() {
        let group = API.ChatHarnessModels(
            available: true, harness: .claudeCode, label: "Claude Code",
            models: [
                API.ChatModel(default: true, defaultEffort: .high, efforts: [.high], id: "opus", label: "Opus")
            ]
        )
        let selected = ChatModelEffortPickerLogic.resolve(
            harnessModels: [group], selectedHarness: .claudeCode, selectedModel: "opus", selectedEffort: .high,
            sessionHarness: .claudeCode, sessionModel: "sonnet", sessionEffort: .low
        )
        #expect(selected.pillLabel == "Opus · High")
        let session = ChatModelEffortPickerLogic.resolve(
            harnessModels: [], selectedHarness: nil, selectedModel: nil, selectedEffort: nil,
            sessionHarness: .claudeCode, sessionModel: "sonnet", sessionEffort: .low
        )
        #expect(session.pillLabel == "sonnet · Low")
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
