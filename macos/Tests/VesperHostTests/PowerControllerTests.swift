import Foundation
import Testing
import VesperCore
@testable import VesperHost

@MainActor
@Suite("PowerController")
struct PowerControllerTests {
    @Test("holds userInitiated + idleSystemSleepDisabled activity across active chat and coordinator runs and releases on idle or setting off")
    func holdsAndReleasesSleepBlockerAcrossRunLifecycle() {
        var settings = NativeSettings.defaults().power
        var liveRuns: [RunSummary] = []
        var begun: [(options: ProcessInfo.ActivityOptions, reason: String, token: NSObject)] = []
        var ended: [NSObject] = []

        let controller = PowerController(hooks: PowerController.Hooks(
            settings: { settings },
            liveRuns: { liveRuns },
            client: { nil },
            pause: { _ in },
            resume: {},
            refreshRuns: {},
            notice: { _, _ in },
            noticeChanged: {},
            beginSleepBlocker: { options, reason in
                let token = NSObject()
                begun.append((options, reason, token))
                return token
            },
            endSleepBlocker: { activity in
                if let obj = activity as? NSObject {
                    ended.append(obj)
                }
            }
        ))

        controller.update()
        #expect(!controller.isHoldingSleepBlocker)
        #expect(begun.isEmpty)

        // Active chat run acquires the blocker with both idleSystemSleepDisabled and userInitiated (App Nap disabled).
        liveRuns = [RunSummary(id: "chat-1", state: "running", purpose: "chat")]
        controller.update()
        #expect(controller.isHoldingSleepBlocker)
        #expect(begun.count == 1)
        #expect(begun[0].options.contains(.idleSystemSleepDisabled))
        #expect(begun[0].options.contains(.userInitiated))
        #expect(begun[0].reason == "Vesper runs are working")

        // Handing off to an active space_coordinator run keeps the existing assertion without re-creating it.
        liveRuns = [RunSummary(id: "coord-1", state: "starting", purpose: "space_coordinator")]
        controller.update()
        #expect(controller.isHoldingSleepBlocker)
        #expect(begun.count == 1)
        #expect(ended.isEmpty)

        // Turning off preventSleepWhileRunning immediately ends the held assertion.
        settings.preventSleepWhileRunning = false
        controller.update()
        #expect(!controller.isHoldingSleepBlocker)
        #expect(ended.count == 1)
        #expect(ended[0] === begun[0].token)

        // Turning preventSleepWhileRunning back on while the run is still working re-acquires the assertion.
        settings.preventSleepWhileRunning = true
        controller.update()
        #expect(controller.isHoldingSleepBlocker)
        #expect(begun.count == 2)

        // Once the chat segment settles to waiting for human_reply (or leaves liveRuns), the assertion ends.
        liveRuns = [RunSummary(id: "chat-1", state: "waiting", purpose: "chat", waitReason: "human_reply")]
        controller.update()
        #expect(!controller.isHoldingSleepBlocker)
        #expect(ended.count == 2)
        #expect(ended[1] === begun[1].token)
    }
}
