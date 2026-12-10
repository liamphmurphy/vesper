import Testing
import VesperCore

@Suite("Space PR quality gates display helpers")
struct PRGateSpaceTests {
    @Test("presetPolicy round-trips detectedPreset and enabled counts")
    func presetPolicyRoundTrips() {
        let off = PRGateConfigDisplay.presetPolicy(.off)
        #expect(PRGateConfigDisplay.detectedPreset(for: off) == .off)
        #expect(PRGateConfigDisplay.enabledGateLabels(off).isEmpty)

        let fast = PRGateConfigDisplay.presetPolicy(.fast)
        #expect(PRGateConfigDisplay.detectedPreset(for: fast) == .fast)
        #expect(PRGateConfigDisplay.enabledGateLabels(fast).count == 3)

        let standard = PRGateConfigDisplay.presetPolicy(.standard)
        #expect(PRGateConfigDisplay.detectedPreset(for: standard) == .standard)
        #expect(PRGateConfigDisplay.enabledGateLabels(standard).count == 8)

        let strict = PRGateConfigDisplay.presetPolicy(.strict)
        #expect(PRGateConfigDisplay.detectedPreset(for: strict) == .strict)
        #expect(PRGateConfigDisplay.enabledGateLabels(strict).count == 10)
    }

    @Test("spaceSetupPrompt mentions repos, tools, and existing floor policy")
    func spaceSetupPromptFormatsContext() {
        let withRepos = PRGateConfigDisplay.spaceSetupPrompt(
            spaceName: "Vesper",
            repoUrls: ["https://github.com/liamphmurphy/vesper.git"],
            currentPolicy: PRGateConfigDisplay.presetPolicy(.fast)
        )
        #expect(withRepos.contains("Vesper"))
        #expect(withRepos.contains("https://github.com/liamphmurphy/vesper.git"))
        #expect(withRepos.contains("infer_repo_gates"))
        #expect(withRepos.contains("propose_pr_gate_settings"))
        #expect(withRepos.contains("space_pr_gates"))
        #expect(withRepos.contains("fast (3/10 active"))

        let withoutRepos = PRGateConfigDisplay.spaceSetupPrompt(
            spaceName: "Scratchpad",
            repoUrls: [],
            currentPolicy: nil
        )
        #expect(withoutRepos.contains("Scratchpad"))
        #expect(withoutRepos.contains("propose_pr_gate_settings"))
        #expect(!withoutRepos.contains("Current Space PR gates"))
    }
}
