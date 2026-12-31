import AppIntents
import Foundation
import VesperCore

/// Saves a note to the Knowledge Inbox without opening the app when the Mac is reachable, so it
/// works from the Action button or Siri mid-task. When it isn't, it opens the capture sheet with
/// the text, where it can be queued offline.
struct CaptureToVesperIntent: AppIntent {
    static let title: LocalizedStringResource = "Capture to Vesper"
    static let description: IntentDescription? = IntentDescription(
        "Saves a quick note to your Knowledge Inbox in Vesper.",
        categoryName: "Capture"
    )
    static let supportedModes: IntentModes = [.background, .foreground(.dynamic)]

    @Parameter(
        title: "Text",
        inputOptions: String.IntentInputOptions(multiline: true),
        requestValueDialog: "What do you want to capture?"
    )
    var text: String

    static var parameterSummary: some ParameterSummary {
        Summary("Capture \(\.$text) to Vesper")
    }

    @MainActor
    func perform() async throws -> some IntentResult & ProvidesDialog {
        let call: APICall
        switch Capture.buildCaptureRequest(CaptureInput(kind: .note, text: text)) {
        case .failure(let error):
            throw CompanionIntentError.failed(error.message)
        case .success(let built):
            call = built
        }

        let unreachableReason: String
        do {
            let client = try await CompanionIntentSupport.client()
            try await client.send(call)
            return .result(dialog: "Saved to your Knowledge Inbox.")
        } catch CompanionIntentError.notPaired {
            throw CompanionIntentError.notPaired
        } catch let error as APIError where error != .unreachable && error != .timeout {
            // The Mac answered and refused; reopening the sheet wouldn't change that.
            throw CompanionIntentError.from(error)
        } catch {
            unreachableReason = CompanionIntentError.from(error).message
        }

        try await continueInForeground("\(unreachableReason) Open Vesper to queue the note?")
        AppRouter.shared.captureRequest = CaptureRequest(text: text)
        return .result(dialog: "Opened the capture sheet in Vesper.")
    }
}

/// Starts a chat with a persona and opens it. The chat is created by the app's `newChatRequest`
/// handling, which waits for the connection when the app was just launched.
struct AskPersonaIntent: AppIntent {
    static let title: LocalizedStringResource = "Ask a Persona"
    static let description: IntentDescription? = IntentDescription(
        "Starts a new Vesper chat with a persona and opens it.",
        categoryName: "Chats"
    )
    static let supportedModes: IntentModes = .foreground

    @Parameter(title: "Persona", requestValueDialog: "Which persona?")
    var persona: PersonaEntity

    @Parameter(
        title: "Prompt",
        inputOptions: String.IntentInputOptions(multiline: true),
        requestValueDialog: "What do you want to ask?"
    )
    var prompt: String

    static var parameterSummary: some ParameterSummary {
        Summary("Ask \(\.$persona) \(\.$prompt)")
    }

    @MainActor
    func perform() async throws -> some IntentResult {
        guard CompanionServices.connection.state != .unpaired else { throw CompanionIntentError.notPaired }
        let trimmed = prompt.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { throw CompanionIntentError.failed("Write something to ask first.") }
        AppRouter.shared.tab = .chats
        AppRouter.shared.newChatRequest = NewChatRequest(personaId: persona.id, prompt: trimmed)
        return .result()
    }
}

struct OpenNeedsYouIntent: AppIntent {
    static let title: LocalizedStringResource = "Open Needs You"
    static let description: IntentDescription? = IntentDescription(
        "Opens the approvals and questions waiting on you.",
        categoryName: "Navigation"
    )
    static let supportedModes: IntentModes = .foreground

    @MainActor
    func perform() async throws -> some IntentResult {
        AppRouter.shared.openNeedsYou()
        return .result()
    }
}

/// Action-Button / Lock-Screen hands-free Voice Triage: opens straight into listening
/// and routes speech to Knowledge capture, reminders, or spoken Needs You approvals.
struct VoiceTriageIntent: AppIntent {
    static let title: LocalizedStringResource = "Voice Triage"
    static let description: IntentDescription? = IntentDescription(
        "Opens hands-free Quick Talk listening for notes, reminders, and Needs You approvals.",
        categoryName: "Capture"
    )
    static let supportedModes: IntentModes = .foreground

    @MainActor
    func perform() async throws -> some IntentResult {
        AppRouter.shared.voiceTriageRequest = VoiceTriageRequest()
        return .result()
    }
}

struct OpenChatIntent: AppIntent {
    static let title: LocalizedStringResource = "Open Chat"
    static let description: IntentDescription? = IntentDescription(
        "Opens one of your recent Vesper chats.",
        categoryName: "Navigation"
    )
    static let supportedModes: IntentModes = .foreground

    @Parameter(title: "Chat", requestValueDialog: "Which chat?")
    var chat: ChatEntity

    static var parameterSummary: some ParameterSummary {
        Summary("Open \(\.$chat)")
    }

    @MainActor
    func perform() async throws -> some IntentResult {
        AppRouter.shared.openChat(id: chat.id, title: chat.title)
        return .result()
    }
}

struct DraftWispIntent: AppIntent {
    static let title: LocalizedStringResource = "Delegate a Task"
    static let description: IntentDescription? = IntentDescription(
        "Drafts a background task for review in Vesper.", categoryName: "Background Tasks"
    )
    static let supportedModes: IntentModes = .foreground

    @Parameter(title: "Task", requestValueDialog: "What should your persona work on?")
    var prompt: String

    @Parameter(title: "Persona")
    var persona: PersonaEntity?

    static var parameterSummary: some ParameterSummary {
        Summary("Delegate a task to \(\.$prompt)") { \.$persona }
    }

    @MainActor
    func perform() async throws -> some IntentResult {
        guard CompanionServices.connection.state != .unpaired else { throw CompanionIntentError.notPaired }
        let router = AppRouter.shared
        guard router.wispDraftRequest == nil else {
            throw CompanionIntentError.failed("Finish reviewing your open task draft in Vesper first.")
        }
        router.openWisps()
        router.wispDraftRequest = WispDraftRequest(prompt: prompt, persona: persona, submitOnOpen: true)
        return .result()
    }
}

struct OpenWispsIntent: AppIntent {
    static let title: LocalizedStringResource = "Open Tasks"
    static let description: IntentDescription? = IntentDescription(
        "Shows background task status and decisions waiting for review.", categoryName: "Background Tasks"
    )
    static let supportedModes: IntentModes = .foreground

    @MainActor
    func perform() async throws -> some IntentResult {
        AppRouter.shared.openWisps()
        return .result()
    }
}

/// Spoken phrases and Spotlight / Action button entries. Each phrase names the app once, as
/// App Shortcuts require.
struct VesperAppShortcuts: AppShortcutsProvider {
    static var appShortcuts: [AppShortcut] {
        AppShortcut(
            intent: CaptureToVesperIntent(),
            phrases: [
                "Capture to \(.applicationName)",
                "Save a note in \(.applicationName)",
                "Add to my \(.applicationName) inbox",
            ],
            shortTitle: "Capture",
            systemImageName: "tray.and.arrow.down"
        )
        AppShortcut(
            intent: AskPersonaIntent(),
            phrases: [
                "Ask a persona in \(.applicationName)",
                "Start a \(.applicationName) chat",
            ],
            shortTitle: "Ask a Persona",
            systemImageName: "bubble.left.and.text.bubble.right"
        )
        AppShortcut(
            intent: OpenNeedsYouIntent(),
            phrases: [
                "Open Needs You in \(.applicationName)",
                "What needs me in \(.applicationName)",
            ],
            shortTitle: "Needs You",
            systemImageName: "tray"
        )
        AppShortcut(
            intent: VoiceTriageIntent(),
            phrases: [
                "Voice triage in \(.applicationName)",
                "Quick talk in \(.applicationName)",
                "Talk to \(.applicationName)",
            ],
            shortTitle: "Voice Triage",
            systemImageName: "waveform.and.mic"
        )
        AppShortcut(
            intent: DraftWispIntent(),
            phrases: ["Delegate a Task in \(.applicationName)"],
            shortTitle: "Delegate Task",
            systemImageName: "sparkles"
        )
        AppShortcut(
            intent: OpenWispsIntent(),
            phrases: ["Open Tasks in \(.applicationName)"],
            shortTitle: "Tasks",
            systemImageName: "sparkles"
        )
        AppShortcut(
            intent: OpenChatIntent(),
            phrases: [
                "Open a chat in \(.applicationName)",
                "Open a \(.applicationName) chat",
            ],
            shortTitle: "Open Chat",
            systemImageName: "bubble.left.and.bubble.right"
        )
    }
}
