import Observation
import SwiftUI
import VesperCore

/// The companion's top-level tabs, the desktop sidebar's order: Home (with Needs You and Activity
/// under it), Chats, Spaces, Knowledge and Library. Everything else lives in the More sheet
/// behind Home's avatar button.
enum AppTab: Hashable {
    case home, chats, spaces, knowledge, library
}

/// Screens pushed onto Home's NavigationStack (Needs You and Activity details are pushed by their
/// own `NeedsYouRoute` / `ActivityRoute` values on the same stack).
enum HomeRoute: Hashable {
    case needsYou
    case activity
}

/// Destinations pushed onto the More sheet's (and the Spaces tab's) NavigationStack.
enum MoreRoute: Hashable {
    case spaces
    case space(String)
    case learn
    case library
    case connection
    case offlineQueue
    case diagnostics
    case wisps
}

/// What a request to open the capture sheet carries, so a Shortcut, share or deep link can prefill it.
struct CaptureRequest: Identifiable, Equatable {
    let id = UUID()
    var text: String?
}

/// What a request to start a chat carries (App Intents and Shortcuts use it).
struct NewChatRequest: Identifiable, Equatable {
    let id = UUID()
    var personaId: String?
    var prompt: String?
}

/// Request to launch Hands-Free "Quick Talk" Voice Triage immediately.
struct VoiceTriageRequest: Identifiable, Equatable {
    let id = UUID()
}

/// One connection and router for the whole process. App Intents run in the app process and must
/// reach the same paired connection as the UI, so it can't live in a view's @State.
@MainActor
enum CompanionServices {
    static let connection = CompanionConnectionManager()
}

/// Routes `vesper://` links (the desktop's format, parsed by `DeepLinks`) and in-app requests to a
/// tab plus a pending destination. Each tab owns its own NavigationStack and consumes (clears) the
/// pending value that belongs to it.
@MainActor
@Observable
final class AppRouter {
    static let shared = AppRouter()

    var tab: AppTab = .home
    /// Home's stack: `HomeRoute`, `NeedsYouRoute` and `ActivityRoute` values.
    var homePath = NavigationPath()
    var spacesPath: [MoreRoute] = []
    /// The More sheet's stack while it is open; nil when it is closed.
    var moreSheetPath: [MoreRoute]?

    var pendingChat: CompanionChatFilterLogic.NavigationTarget?
    var pendingKnowledgePageId: String?
    var wispDraftRequest: WispDraftRequest?
    var captureRequest: CaptureRequest?
    var newChatRequest: NewChatRequest?
    var voiceTriageRequest: VoiceTriageRequest?
    /// Pairing link opened from outside the app (e.g. the Camera app scanning the Mac's QR code).
    var pendingPairingURI: String?
    /// A link we refused, shown once so a bad link isn't silently ignored.
    var rejectedLinkMessage: String?

    /// Opens a URL handed to the app. Returns false when it isn't ours or fails validation.
    @discardableResult
    func open(url: URL) -> Bool {
        let raw = url.absoluteString
        if raw.lowercased().hasPrefix("vesper-pair://") {
            pendingPairingURI = raw
            return true
        }
        if url.scheme == "vesper", (url.host == "tasks" || url.host == "wisps"),
           (url.path.isEmpty || url.path == "/"), url.user == nil, url.password == nil,
           url.port == nil, url.query == nil, url.fragment == nil {
            openWisps()
            return true
        }
        switch DeepLinks.parse(raw) {
        case .rejected(let reason):
            rejectedLinkMessage = "Couldn't open that Vesper link (\(reason))."
            return false
        case .ok(.capture):
            captureRequest = CaptureRequest()
            return true
        case .ok(.navigate(let path)):
            return navigate(path: path)
        }
    }

    func openChat(id: String, title: String = "Chat", messageId: String? = nil) {
        tab = .chats
        pendingChat = .init(chatId: id, initialTitle: title, focusMessageId: messageId)
    }

    func openKnowledgePage(id: String) {
        tab = .knowledge
        pendingKnowledgePageId = id
    }

    func openRun(id: String) {
        openHome([.activity], then: ActivityRoute.run(id))
    }

    func openNeedsYou() {
        openHome([.needsYou])
    }

    func openActivity() {
        openHome([.activity])
    }

    func openMore() {
        moreSheetPath = []
    }

    func openWisps() {
        moreSheetPath = [.wisps]
    }

    func openSpaces() {
        tab = .spaces
        spacesPath = []
    }

    func openSpace(id: String) {
        tab = .spaces
        spacesPath = [.space(id)]
    }

    private func openHome(_ routes: [HomeRoute], then detail: ActivityRoute? = nil) {
        tab = .home
        moreSheetPath = nil
        var path = NavigationPath()
        routes.forEach { path.append($0) }
        if let detail { path.append(detail) }
        homePath = path
    }

    private func navigate(path: String) -> Bool {
        guard let dest = ccCompRouteDestination(path: path) else {
            rejectedLinkMessage = "That Vesper link has no screen on iPhone."
            return false
        }
        switch dest {
        case .inbox:
            openNeedsYou()
        case .voiceTriage:
            voiceTriageRequest = VoiceTriageRequest()
        case .mission:
            openActivity()
        case .chat(let id):
            openChat(id: id)
        case .knowledge(let id):
            openKnowledgePage(id: id)
        case .run(let id):
            openRun(id: id)
        case .spaces:
            openSpaces()
        case .space(let id):
            openSpace(id: id)
        case .activityWork:
            // Tickets and epics have no phone screen; Activity is the closest view of that work.
            openActivity()
        }
        return true
    }
}
