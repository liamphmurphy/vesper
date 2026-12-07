import Foundation
import VesperClient

/// Pure state, copy, validation, and sidebar-navigation helpers for Vesper's first-run
/// Welcome Wizard. Backed by Rust core (`shell/workspace/onboarding.rs`).
public enum OnboardingLogic {
    public static let navId = "onboarding"
    public static let stepPrefix = "step:"
    public static let nameMax = 80
    public static let roleMax = 80

    /// Which onboarding flow to present:
    /// - `.full`: until the user completes onboarding (`onboarded_at == nil`), or when re-run via `?setup`.
    /// - `.harnessOnly`: already onboarded, but no harness is currently connected for chats.
    public enum WizardMode: String, Sendable, Equatable {
        case full
        case harnessOnly
    }

    /// 0 is the Assistant's greeting; 1–4 are the interactive setup steps.
    public enum WizardStep: Int, Sendable, Equatable, Hashable, CaseIterable {
        case greeting = 0
        case aboutYou = 1
        case connectHarness = 2
        case appTour = 3
        case firstPersona = 4

        public var title: String {
            switch self {
            case .greeting: "Welcome"
            case .aboutYou: "About you"
            case .connectHarness: "Connect a harness"
            case .appTour: "Tour of Vesper"
            case .firstPersona: "Your first persona"
            }
        }

        public var stepIcon: String {
            switch self {
            case .greeting: "star"
            case .aboutYou: "users"
            case .connectHarness: "agents"
            case .appTour: "dashboard"
            case .firstPersona: "msg"
            }
        }
    }

    public enum StepRowState: String, Sendable, Equatable {
        case done
        case current
        case todo
    }

    public static let setupSteps: [WizardStep] = [.aboutYou, .connectHarness, .appTour, .firstPersona]

    public static let setupRows: [String] = setupSteps.map(\.title)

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

    public static func initialStep(for mode: WizardMode) -> WizardStep {
        WizardStep(rawValue: Int(shWsOnboardingInitialStep(mode: mode.rawValue))) ?? .greeting
    }

    /// Progress fraction (0.0...1.0): each step counts once it is finished.
    public static func setupProgress(step: WizardStep) -> Double {
        shWsOnboardingSetupProgress(step: Int64(step.rawValue))
    }

    public static func rowState(row: Int, step: WizardStep) -> StepRowState {
        StepRowState(rawValue: shWsOnboardingRowState(row: Int64(row), step: Int64(step.rawValue))) ?? .todo
    }

    /// "Good morning" from 05:00–11:59, "Good afternoon" until 17:59, then "Good evening".
    public static func greeting(hour: Int) -> String {
        shWsOnboardingGreeting(hour: Int64(hour))
    }

    /// What the default Assistant says above each step's card.
    public static func assistantLine(step: WizardStep, mode: WizardMode = .full, hour: Int) -> String {
        shWsOnboardingAssistantLine(step: Int64(step.rawValue), mode: mode.rawValue, hour: Int64(hour))
    }

    // MARK: - Sidebar progress navigator

    public static func sidebarNavModel(mode: WizardMode, step: WizardStep) -> NavModel {
        let built = shWsOnboardingSidebarNavModel(mode: mode.rawValue, step: Int64(step.rawValue))
        return NavModel(
            id: built.id,
            title: built.title,
            sections: [
                NavSection(
                    id: "onboarding-steps",
                    title: built.sectionTitle,
                    items: built.items.map { item in
                        NavItem(
                            id: item.id,
                            title: item.title,
                            icon: item.icon,
                            status: item.statusTone.flatMap(Tone.init(rawValue:)),
                            trailing: item.trailing,
                            disabled: item.disabled
                        )
                    }
                ),
            ],
            selectedId: built.selectedId
        )
    }

    /// Maps a click on a completed sidebar row back to its wizard step.
    public static func stepFromNavCommand(_ command: NativeCommand) -> WizardStep? {
        guard case .navActivate(let nId, let itemId, _) = command else { return nil }
        return shWsOnboardingStepFromNav(navigatorId: nId, itemId: itemId)
            .flatMap { WizardStep(rawValue: Int($0)) }
    }

    // MARK: - Profile helpers

    /// The photo circle's live letter as the person types their name.
    public static func initialOf(_ name: String) -> String {
        shWsOnboardingInitialOf(name: name)
    }

    /// First-boot placeholder name isn't worth prefilling.
    public static func prefillName(_ name: String?) -> String {
        shWsOnboardingPrefillName(name: name)
    }

    /// First-boot placeholder email isn't worth prefilling.
    public static func prefillEmail(_ email: String?) -> String {
        shWsOnboardingPrefillEmail(email: email)
    }

    public static func isValidRole(_ role: String) -> Bool {
        shWsOnboardingIsValidRole(role: role)
    }

    public static func isValidName(_ name: String) -> Bool {
        shWsOnboardingIsValidName(name: name)
    }

    /// Builds a `ProfilePatch` that updates name & role and promotes a typed email to primary
    /// without clearing existing addresses when the optional email field is left blank.
    public static func profilePatch(
        name: String,
        role: String,
        email: String,
        existingEmails: [String]?
    ) -> API.ProfilePatch {
        let p = shWsOnboardingProfilePatch(name: name, role: role, email: email, existingEmails: existingEmails)
        return API.ProfilePatch(emails: p.emails, name: p.name, roleTitle: p.roleTitle)
    }

    /// Save "What I do" to Assistant memory once, not again when setup is re-run unchanged.
    public static func shouldSaveWorkMemory(role: String, previousRole: String?) -> Bool {
        shWsOnboardingShouldSaveWorkMemory(role: role, previousRole: previousRole)
    }

    // MARK: - Harness setup helpers

    public struct HarnessCardSpec: Sendable, Equatable, Identifiable {
        public let harness: API.Harness
        public let label: String
        public let by: String
        public let images: Bool
        public let subscriptionOnly: Bool
        public let secretName: String
        public let signInProvider: API.SignInProvider

        public var id: String { harness.rawValue }
    }

    public static let harnessCards: [HarnessCardSpec] = [
        HarnessCardSpec(
            harness: .claudeCode,
            label: "Claude Code",
            by: "Anthropic · subscription or API key",
            images: false,
            subscriptionOnly: false,
            secretName: "harness:anthropic",
            signInProvider: .claude
        ),
        HarnessCardSpec(
            harness: .codex,
            label: "Codex",
            by: "OpenAI · subscription or API key",
            images: true,
            subscriptionOnly: false,
            secretName: "harness:openai",
            signInProvider: .codex
        ),
        HarnessCardSpec(
            harness: .antigravity,
            label: "Antigravity",
            by: "Google · Antigravity sign-in",
            images: true,
            subscriptionOnly: true,
            secretName: "harness:google",
            signInProvider: .antigravity
        ),
    ]

    public static let imageHarnesses: Set<API.Harness> = [.codex, .antigravity]

    public static func credentialPlaceholder(
        harness: API.Harness,
        kind: API.HarnessVerifyRequest.Kind
    ) -> String {
        shWsOnboardingCredentialPlaceholder(harness: harness.rawValue, kind: kind.rawValue)
    }

    public static func credentialHelp(
        harness: API.Harness,
        kind: API.HarnessVerifyRequest.Kind
    ) -> String {
        shWsOnboardingCredentialHelp(harness: harness.rawValue, kind: kind.rawValue)
    }

    /// Which verified harness runs the persona-drafting step (Claude Code preferred when connected).
    public static func setupHarness(verified: [API.Harness]) -> API.Harness? {
        shWsOnboardingSetupHarness(verified: verified.map(\.rawValue))
            .map(API.Harness.init(rawValue:))
    }

    public static func harnessHint(verified: [API.Harness]) -> String {
        shWsOnboardingHarnessHint(verified: verified.map(\.rawValue))
    }

    /// Harnesses already reported available by `GET /chat-models`, mapped to their model counts.
    public static func alreadyVerifiedHarnesses(from groups: [API.ChatHarnessModels]) -> [API.Harness: Int] {
        let inputs = groups.map {
            ShWsOnboardingHarnessGroupInput(
                harness: $0.harness.rawValue,
                available: $0.available,
                modelCount: Int64($0.models.count)
            )
        }
        var out: [API.Harness: Int] = [:]
        for (k, v) in shWsOnboardingAlreadyVerifiedHarnesses(groups: inputs) {
            out[API.Harness(rawValue: k)] = Int(v)
        }
        return out
    }

    // MARK: - Default apps tour

    public struct AppTourItem: Sendable, Equatable, Identifiable {
        public let id: String
        public let name: String
        public let icon: String
        public let badge: String
        public let tagline: String
        public let summary: String
        public let highlights: [String]
        public let subTools: [String]
        public let href: String

        public init(
            id: String,
            name: String,
            icon: String,
            badge: String,
            tagline: String,
            summary: String,
            highlights: [String],
            subTools: [String] = [],
            href: String
        ) {
            self.id = id
            self.name = name
            self.icon = icon
            self.badge = badge
            self.tagline = tagline
            self.summary = summary
            self.highlights = highlights
            self.subTools = subTools
            self.href = href
        }
    }

    public static let defaultAppTour: [AppTourItem] = [
        AppTourItem(
            id: "chat",
            name: "Chat",
            icon: "msg",
            badge: "Conversations",
            tagline: "Talk with personas, run coding turns, and use Live Voice",
            summary: "Your main workspace for talking with your Assistant and custom personas—with live diffs, interactive canvases, second opinions, and hands-free Live Voice.",
            highlights: [
                "Switch personas or @mention several in the same thread",
                "Inspect code diffs, live app playgrounds, and rich interactive cards",
                "Switch into Live Voice for real-time spoken conversations",
            ],
            href: "/chat"
        ),
        AppTourItem(
            id: "spaces",
            name: "Spaces",
            icon: "spaces",
            badge: "Projects",
            tagline: "Focused hubs for repos, chats, Knowledge, and tasks",
            summary: "Group everything around a project or topic into a Space. Attach GitHub repositories, link Knowledge pages, track tasks, and assign a default persona.",
            highlights: [
                "Share context, instructions, and connectors across every chat in a Space",
                "Attach git repositories to branch, test, and open pull requests",
                "Keep Space-specific tasks and code reviews in one view",
            ],
            href: "/spaces"
        ),
        AppTourItem(
            id: "knowledge",
            name: "Knowledge",
            icon: "wiki",
            badge: "Notes & Docs",
            tagline: "Linked Markdown notes, Docs, Slides, Designs, and graph",
            summary: "Your personal notes and shared agent wiki live together—with an Obsidian-style explorer, rich Docs, slide decks, UI Designs, and a live link graph.",
            highlights: [
                "Organize folders and [[wikilinks]] with an interactive graph view",
                "Draft and collaborate on Docs, Slides, and UI Designs alongside chat",
                "Review or approve edits your personas suggest to your wiki",
            ],
            href: "/knowledge"
        ),
        AppTourItem(
            id: "library",
            name: "Library",
            icon: "library",
            badge: "Media & Files",
            tagline: "Every image, video, audio track, PDF, and saved link",
            summary: "Everything your personas generate or you save lands in Library. Filter by media type, preview with Quick Look, or embed straight into Knowledge.",
            highlights: [
                "Browse generated images, videos, music, PDFs, and saved links",
                "Quick Look previews and one-click Knowledge embeds",
                "Pin reference portraits for consistent persona and personal likeness",
            ],
            href: "/library"
        ),
        AppTourItem(
            id: "browser",
            name: "Browser",
            icon: "compass",
            badge: "Web",
            tagline: "Built-in tabbed browser you can share live with personas",
            summary: "Read docs, dashboards, and references right inside Vesper—with built-in ad and tracker blocking and one-click tab sharing into any chat.",
            highlights: [
                "Native tabs, bookmarks, and content blocking out of the box",
                "Share your active page directly so a persona sees what you see",
                "Open links inside Vesper by default, or Option-click for Safari",
            ],
            href: "/browser"
        ),
        AppTourItem(
            id: "apps",
            name: "Apps & Tools",
            icon: "dashboard",
            badge: "Workbench",
            tagline: "Built-in power tools plus your own SQLite Custom Apps",
            summary: "Open Home in the sidebar for Vesper’s built-in workbench tools—and ask any persona to scaffold sandboxed Custom Apps with their own SQLite database.",
            highlights: [
                "Build visual Workflows and recurring Scheduled automations",
                "Study with guided Learn courses, inspect Reports, and test APIs in HTTP Client",
                "Create persistent Custom Apps that can even open in standalone windows",
            ],
            subTools: ["Workflows", "Scheduled", "Learn", "Reports", "HTTP Client", "Custom Apps"],
            href: "/home"
        ),
    ]

    public static func nextTourIndex(from current: Int, count: Int = defaultAppTour.count) -> Int? {
        shWsOnboardingNextTourIndex(current: Int64(current), count: Int64(count)).map(Int.init)
    }

    public static func previousTourIndex(from current: Int) -> Int? {
        shWsOnboardingPreviousTourIndex(current: Int64(current)).map(Int.init)
    }

    // MARK: - Natural-language persona drafting helpers

    public static let personaExamples: [String] = [
        "A blunt senior engineer who pairs with me",
        "A dry-witted D&D dungeon master",
        "A calm health coach",
    ]

    /// The hidden setup chat's initial message. `(Vesper setup)` is also recognised by
    /// `server/cmd/fake-harness` (`fakeSetupPersona`), which proposes a persona in reply.
    public static func draftPrompt(_ description: String) -> String {
        shWsOnboardingDraftPrompt(description: description)
    }

    public static func refinePrompt(_ change: String) -> String {
        shWsOnboardingRefinePrompt(change: change)
    }

    /// Up to three concise bullets extracted from a drafted persona's instructions.
    public static func draftBullets(_ instructions: String) -> [String] {
        shWsOnboardingDraftBullets(instructions: instructions)
    }

    public struct DraftEvaluation: Sendable, Equatable {
        public let fresh: API.PersonaProposal?
        public let draft: API.PersonaProposal?
        public let failed: Bool
        public let waiting: Bool
        public let ready: Bool
    }

    /// Evaluates the hidden setup chat's proposals relative to the last send so we know whether
    /// a fresh draft arrived, is still being drafted/imaged, or the turn ended without proposing one.
    public static func evaluateDraft(
        proposals: [API.PersonaProposal],
        beforeIds: Set<String>,
        sentAt: Date?,
        chatRunning: Bool?,
        chatUpdatedAt: Date?,
        proposalsUpdatedAt: Date?
    ) -> DraftEvaluation {
        let inputs = proposals.map {
            ShWsOnboardingProposalInput(id: $0.id, state: $0.state.rawValue, avatarState: $0.avatarState?.rawValue)
        }
        let res = shWsOnboardingEvaluateDraft(
            proposals: inputs,
            beforeIds: Array(beforeIds),
            sentAtEpoch: sentAt?.timeIntervalSince1970,
            chatRunning: chatRunning,
            chatUpdatedAtEpoch: chatUpdatedAt?.timeIntervalSince1970,
            proposalsUpdatedAtEpoch: proposalsUpdatedAt?.timeIntervalSince1970
        )
        return DraftEvaluation(
            fresh: res.freshId.flatMap { id in proposals.last(where: { $0.id == id }) },
            draft: res.draftId.flatMap { id in proposals.last(where: { $0.id == id }) },
            failed: res.failed,
            waiting: res.waiting,
            ready: res.ready
        )
    }
}
