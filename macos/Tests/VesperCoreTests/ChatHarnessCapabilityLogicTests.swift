import Testing
@testable import VesperCore

@Suite("ChatHarnessCapabilityLogic")
struct ChatHarnessCapabilityLogicTests {
    private static let fullCaps = API.HarnessCapabilities(
        nativeCost: true,
        nativeSkills: true,
        offlineTier: false,
        searchResultUrls: true,
        steer: true,
        subagents: true,
        vision: true
    )

    private static let offlineCaps = API.HarnessCapabilities(
        nativeCost: true,
        nativeSkills: false,
        offlineTier: true,
        searchResultUrls: false,
        steer: false,
        subagents: false,
        vision: false
    )

    @Test("Steer copy stays honest when harness cannot steer in-flight")
    func degradedSteerCopy() {
        #expect(ChatHarnessCapabilityLogic.modeLabel(.steer, supportsSteer: true) == "Steer")
        #expect(ChatHarnessCapabilityLogic.modeLabel(.steer, supportsSteer: false) == "Redirect")
        #expect(ChatHarnessCapabilityLogic.actionLabel(.steer, supportsSteer: false) == "Interrupt & Steer")
        #expect(ChatHarnessCapabilityLogic.modeHint(.steer, supportsSteer: false).contains("interrupts"))
        #expect(ChatHarnessCapabilityLogic.liveDiffStatusText(isRunning: true, supportsSteer: false).contains("interrupt & steer"))
        #expect(ChatHarnessCapabilityLogic.diffLineSteerHelpText(path: "a.go", line: 12, supportsSteer: false).contains("Interrupt turn"))
    }

    @Test("Offline tier badge and attachment help reflect server capabilities")
    func offlineTierSummary() {
        #expect(ChatHarnessCapabilityLogic.offlineTierBadgeSummary(Self.fullCaps) == nil)
        let summary = ChatHarnessCapabilityLogic.offlineTierBadgeSummary(Self.offlineCaps)
        #expect(summary?.contains("no vision") == true)
        #expect(summary?.contains("no subagents") == true)
        #expect(summary?.contains("interrupt-only steer") == true)
        #expect(ChatHarnessCapabilityLogic.attachmentHelpText(supportsVision: false).contains("vision"))
    }

    @Test("Capabilities resolve from ChatHarnessModels without vendor checks")
    func lookupFromModels() {
        let models = [
            API.ChatHarnessModels(available: true, capabilities: Self.fullCaps, harness: .antigravity, label: "Antigravity", models: []),
            API.ChatHarnessModels(available: true, capabilities: Self.offlineCaps, harness: .local, label: "Local", models: []),
        ]
        #expect(ChatHarnessCapabilityLogic.supportsSteer(ChatHarnessCapabilityLogic.capabilities(for: .antigravity, in: models)) == true)
        #expect(ChatHarnessCapabilityLogic.supportsSteer(ChatHarnessCapabilityLogic.capabilities(for: .local, in: models)) == false)
        #expect(ChatHarnessCapabilityLogic.supportsSteer(nil) == true)
    }
}
