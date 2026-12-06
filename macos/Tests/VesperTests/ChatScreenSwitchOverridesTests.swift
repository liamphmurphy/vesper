import Testing
import VesperCore
@testable import Vesper

@MainActor
@Suite("ChatScreenSwitchOverrides")
struct ChatScreenSwitchOverridesTests {
    @Test("switching chats resets harness, model, effort, and repo overrides while preserving newChatPersonaId")
    func resetForChatSwitchClearsComposerOverrides() {
        let model = ChatScreenModel()
        model.selectedHarness = .codex
        model.selectedModel = "gpt-5"
        model.selectedEffort = .high
        model.selectedRepoUrl = "https://github.com/acme/repo"
        model.newChatPersonaId = "persona-incoming"
        model.inlineRenamingChatId = "chat-a"
        model.inlineRenameDraft = "Draft title"
        model.stoppingChatId = "chat-a"
        model.inspectorTabId = ChatInspectorLogic.turnTabId
        model.focusedScriptId = "script-1"

        model.resetForChatSwitch(from: "chat-a")

        #expect(model.selectedHarness == nil)
        #expect(model.selectedModel == nil)
        #expect(model.selectedEffort == nil)
        #expect(model.selectedRepoUrl == nil)
        #expect(model.inlineRenamingChatId == nil)
        #expect(model.inlineRenameDraft.isEmpty)
        #expect(model.stoppingChatId == nil)
        #expect(model.inspectorTabId.isEmpty)
        #expect(model.focusedScriptId == nil)
        // Query-driven persona selection for `/chat?new&persona=...` must not be clobbered.
        #expect(model.newChatPersonaId == "persona-incoming")
    }

    @Test("switching chats leaves stoppingChatId intact when a different chat is stopping")
    func resetForChatSwitchPreservesOtherChatStoppingState() {
        let model = ChatScreenModel()
        model.selectedHarness = .claudeCode
        model.selectedModel = "claude-opus-4-6"
        model.selectedEffort = .max
        model.selectedRepoUrl = "https://github.com/acme/other"
        model.stoppingChatId = "chat-b"

        model.resetForChatSwitch(from: "chat-a")

        #expect(model.selectedHarness == nil)
        #expect(model.selectedModel == nil)
        #expect(model.selectedEffort == nil)
        #expect(model.selectedRepoUrl == nil)
        #expect(model.stoppingChatId == "chat-b")
    }
}
