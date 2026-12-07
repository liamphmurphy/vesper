import Foundation
import VesperClient

/// A screen the Mac app draws natively instead of the web view. Each native-screen ticket adds its
/// case and route; the placeholder only exists to prove the path end to end.
public enum NativeScreen: String, Sendable, CaseIterable {
    case home
    case debugPlaceholder
    case inbox
    case mission
    case library
    case browser
    case pdf
    /// /native-debug/markdown: every markdown feature through `MarkdownView` (debug only).
    case markdownDebug
    /// /native-debug/scenes: all 59 activity scenes and the pooled persona character view (debug only).
    case scenesDebug
    /// /native-debug/embeds: chat embeds (math, mermaid, SVG, apps) in a lazy list (debug only).
    case embedsDebug
    case dev
    case http
    case learn
    case learnCourse
    case scheduled
    case reports
    case knowledge
    case knowledgeGraph
    case knowledgePage
    case workflows
    case workflowEditor
    case workflowRun
    case chat
    case chatDetail
    case rootLanding
    case setup
    case appsRedirect
    case spacesHome
    case spaceNew
    case spaceDetail
    case artifactDetail
    case artifactReview
    case docEditor
    case slidesEditor
    case slidesPresent
    case designEditor
    case designPresent
    case customApp
    case printKnowledge
    case printArtifact
    case sheetDetail
    case calendar
    case maps
    case recorder
    case mail
    case evals
    case prWorkbench
    case prWorkbenchDetail
    case warRoom
    case warRoomDetail
    case codegraph
    case dbStudio

    /// Screens sharing one SwiftUI root host so navigating between them preserves sidebar & chrome state.
    public var hostGroup: NativeScreen {
        NativeScreen(rawValue: shNavNativeScreenHostGroup(screen: rawValue)) ?? self
    }

    /// The sidebar area this screen belongs to: tools and Custom Apps live under Home,
    /// Inbox and the PDF viewer under none.
    public var area: AreaId? {
        shNavNativeScreenArea(screen: rawValue).flatMap(AreaId.init(rawValue:))
    }
}

/// A path resolved to a native screen, with its path parameters and query items (decoded).
public struct NativeRouteMatch: Sendable, Equatable {
    public var screen: NativeScreen
    public var path: String
    public var params: [String: String]
    public var query: [String: String]

    public init(screen: NativeScreen, path: String, params: [String: String] = [:], query: [String: String] = [:]) {
        self.screen = screen
        self.path = path
        self.params = params
        self.query = query
    }
}

/// One path pattern: literal segments, `:name` captures one segment, a trailing `*` captures the rest
/// (as `params["*"]`).
public struct NativeRoute: Sendable, Equatable {
    public var pattern: String
    public var screen: NativeScreen

    public init(_ pattern: String, _ screen: NativeScreen) {
        self.pattern = pattern
        self.screen = screen
    }
}

/// Which in-app paths a tab draws natively. Routes resolve in order; a screen that isn't enabled
/// resolves to nil, so the web view keeps it. Screens move over one at a time by adding a route.
/// Backed by the Rust core (`shell/nav/native_routes.rs`).
public struct NativeRouteRegistry: Sendable {
    public var routes: [NativeRoute]
    public var enabled: Set<NativeScreen>

    public init(routes: [NativeRoute], enabled: Set<NativeScreen>) {
        self.routes = routes
        self.enabled = enabled
    }

    /// Every native route in the app. Order matters: put specific patterns before general ones.
    public static let allRoutes: [NativeRoute] = [
        NativeRoute("/native-debug", .debugPlaceholder),
        NativeRoute("/native-debug/markdown", .markdownDebug),
        NativeRoute("/native-debug/scenes", .scenesDebug),
        NativeRoute("/native-debug/embeds", .embedsDebug),
        NativeRoute("/native-debug/:id", .debugPlaceholder),
        NativeRoute("/home", .home),
        NativeRoute("/inbox", .inbox),
        NativeRoute("/mission", .mission),
        NativeRoute("/library", .library),
        NativeRoute("/browser", .browser),
        NativeRoute("/pdf", .pdf),
        // The Dev workspace terminal (SwiftTerm on the workspace's PTY socket or Step Into Run chat microVM).
        NativeRoute("/dev/chat/:chatId", .dev),
        NativeRoute("/dev", .dev),
        // Native HTTP client workbench.
        NativeRoute("/http", .http),
        // Native Sheets (lives in Knowledge: /sheets redirects to /knowledge?kind=sheet), Calendar & Reminders, Local Meeting Recorder, Mail Reader/Compose, and Agent Eval Studio.
        NativeRoute("/sheets", .appsRedirect),
        NativeRoute("/sheets/:id", .sheetDetail),
        NativeRoute("/calendar", .calendar),
        NativeRoute("/maps", .maps),
        NativeRoute("/recorder", .recorder),
        NativeRoute("/mail", .mail),
        NativeRoute("/evals", .evals),
        NativeRoute("/prs/:owner/:repo/:number", .prWorkbenchDetail),
        NativeRoute("/prs", .prWorkbench),
        NativeRoute("/war-room/:id", .warRoomDetail),
        NativeRoute("/war-room", .warRoom),
        NativeRoute("/codegraph", .codegraph),
        NativeRoute("/db-studio", .dbStudio),
        // Guided Learning modules and course study/build screens.
        NativeRoute("/learn", .learn),
        NativeRoute("/learn/:id", .learnCourse),
        // Scheduled tasks and Reports (Costs & Highlights).
        NativeRoute("/scheduled", .scheduled),
        NativeRoute("/reports", .reports),
        NativeRoute("/costs", .reports),
        // Artifact detail and mockup review workspace (specific route before :id).
        NativeRoute("/artifacts/:id/review", .artifactReview),
        NativeRoute("/artifacts/:id", .artifactDetail),
        // Knowledge explorer, home, search, connect, bases, graph and pages (specific routes before :id).
        NativeRoute("/knowledge", .knowledge),
        NativeRoute("/knowledge/graph", .knowledgeGraph),
        NativeRoute("/knowledge/connect", .knowledge),
        NativeRoute("/knowledge/bases", .knowledge),
        NativeRoute("/knowledge/bases/:id", .knowledge),
        NativeRoute("/knowledge/attachments/:id", .knowledge),
        NativeRoute("/knowledge/:id", .knowledgePage),
        NativeRoute("/knowledge/:id/*", .knowledgePage),
        NativeRoute("/wiki", .knowledge),
        NativeRoute("/wiki/*", .knowledgePage),
        // Workflows list, live workflow runs (specific route before :id), and workflow editor.
        NativeRoute("/workflows", .workflows),
        NativeRoute("/workflows/runs/:id", .workflowRun),
        NativeRoute("/workflows/:id", .workflowEditor),
        // Chat landing, Spaces, and conversation detail.
        NativeRoute("/chat", .chat),
        NativeRoute("/chat/:id", .chatDetail),
        NativeRoute("/spaces", .spacesHome),
        NativeRoute("/spaces/new", .spaceNew),
        NativeRoute("/spaces/:id", .spaceDetail),
        // Root landing, onboarding setup, and legacy /apps (now Home) and /apps/docs|slides|designs redirects.
        NativeRoute("/", .rootLanding),
        NativeRoute("/setup", .setup),
        NativeRoute("/apps", .appsRedirect),
        NativeRoute("/apps/docs", .appsRedirect),
        NativeRoute("/apps/docs/:id", .docEditor),
        NativeRoute("/apps/slides", .appsRedirect),
        NativeRoute("/apps/slides/:id", .slidesEditor),
        NativeRoute("/present/slides/:id", .slidesPresent),
        NativeRoute("/apps/designs", .appsRedirect),
        NativeRoute("/apps/designs/:id", .designEditor),
        NativeRoute("/present/designs/:id", .designPresent),
        NativeRoute("/apps/sheets", .appsRedirect),
        NativeRoute("/apps/:slug", .customApp),
        NativeRoute("/print/knowledge/:id", .printKnowledge),
        NativeRoute("/print/artifacts/:id", .printArtifact),
    ]

    /// The app's registry. Debug-only screens are enabled only when `debug` is set.
    public static func standard(debug: Bool) -> NativeRouteRegistry {
        var enabled = Set(NativeScreen.allCases)
        if !debug { enabled.subtract([.debugPlaceholder, .markdownDebug, .scenesDebug, .embedsDebug]) }
        return NativeRouteRegistry(routes: allRoutes, enabled: enabled)
    }

    /// The native screen for an in-app path ("/tickets/PAY-1?tab=runs#x"), or nil for the web view.
    public func resolve(_ href: String) -> NativeRouteMatch? {
        let specs = routes.map { ShNavRouteSpec(pattern: $0.pattern, screen: $0.screen.rawValue) }
        let enabledNames = enabled.map(\.rawValue)
        guard let matched = shNavResolveNativeRoute(href: href, routes: specs, enabled: enabledNames),
              let screen = NativeScreen(rawValue: matched.screen) else { return nil }
        return NativeRouteMatch(screen: screen, path: matched.path, params: matched.params, query: matched.query)
    }

    static func match(_ pattern: String, _ segments: [String]) -> [String: String]? {
        shNavMatchNativeRoute(pattern: pattern, segments: segments)
    }
}
