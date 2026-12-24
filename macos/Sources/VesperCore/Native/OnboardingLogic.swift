import Foundation
import VesperClient

/// Pure state, copy, validation, and sidebar-navigation helpers for Vesper's first-run
/// Welcome Wizard. Backed by Rust core (`shell/workspace/onboarding.rs`).
public enum OnboardingLogic {
    public static let navId = "onboarding"
    public static let nameMax = 80

    /// Which onboarding flow to present:
    /// - `.full`: until the user completes onboarding (`onboarded_at == nil`), or when re-run via `?setup`.
    /// - `.harnessOnly`: already onboarded, but no harness is currently connected for chats.
    public enum WizardMode: String, Sendable, Equatable {
        case full
        case harnessOnly
    }

    public static func wizardMode(me: API.User?, forceSetup: Bool = false) -> WizardMode? {
        shWsOnboardingWizardMode(
            hasUser: me != nil,
            onboardedAt: me?.onboardedAt,
            harnessConnected: me?.harnessConnected,
            forceSetup: forceSetup
        ).flatMap(WizardMode.init(rawValue:))
    }

    public static func needsWizard(me: API.User?) -> Bool {
        wizardMode(me: me) != nil
    }

    /// "Good morning" from 05:00–11:59, "Good afternoon" until 17:59, then "Good evening".
    public static func greeting(hour: Int) -> String {
        shWsOnboardingGreeting(hour: Int64(hour))
    }
}
