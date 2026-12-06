import AppKit
import SwiftUI
import VesperCore

/// Everything a native screen gets from its tab: the route it shows, the shared data store,
/// navigation, find, and the chrome it describes.
@MainActor
@Observable
final class NativeScreenContext {
    private(set) var match: NativeRouteMatch
    /// Incremented on every navigation routed to this screen, including revisits to the same route
    /// (e.g. clicking "Review" in the Inbox popover while already viewing the target chat).
    private(set) var navigationToken = 0
    let store: QueryStore
    let chatStreams: ChatStreamStore
    let find = NativeFindModel()
    var chrome = NativeChrome() {
        didSet { if chrome != oldValue { onChromeChange?(chrome) } }
    }

    /// The screen's handler for its toolbar, title-menu and inspector commands.
    @ObservationIgnored var onCommand: ((NativeCommand) -> Void)?
    @ObservationIgnored var onChromeChange: ((NativeChrome) -> Void)?
    /// Receives `hostedSidebarView` whenever the screen changes its sidebar.
    @ObservationIgnored var onSidebarViewChange: ((AnyView?) -> Void)?
    @ObservationIgnored var sidebarView: AnyView? {
        didSet { onSidebarViewChange?(hostedSidebarView) }
    }
    /// Receives `hostedInspectorView` whenever the screen changes its inspector bodies.
    @ObservationIgnored var onInspectorViewChange: ((((String) -> AnyView?)?) -> Void)?
    /// Optional custom SwiftUI body per `.native` inspector tab id; returning nil falls back to declarative sections.
    @ObservationIgnored var inspectorView: ((String) -> AnyView?)? {
        didSet { onInspectorViewChange?(hostedInspectorView) }
    }

    /// `sidebarView` as the window's sidebar shows it. The window draws it outside this screen's view
    /// tree, so it doesn't inherit the screen host's `.environment(context)`, and a view in it that
    /// reads `NativeScreenContext` would trap.
    var hostedSidebarView: AnyView? {
        sidebarView.map { AnyView($0.environment(self)) }
    }

    /// `inspectorView` as the window's inspector shows it, with this context in each body's
    /// environment for the same reason as `hostedSidebarView`. The Doc, Slides and Design editors'
    /// docked chat reads it as soon as it renders.
    var hostedInspectorView: ((String) -> AnyView?)? {
        guard let inspectorView else { return nil }
        return { [self] tabId in
            inspectorView(tabId).map { AnyView($0.environment(self)) }
        }
    }
    /// The window around the tab, for toasts, shortcuts, Quick Look and its undo manager.
    @ObservationIgnored var window: () -> MainWindowController? = { nil }
    /// The local stack controller when running against the bundled `vesper app` stack.
    @ObservationIgnored var stack: () -> StackController? = { nil }
    /// Opens the local stack Logs window.
    @ObservationIgnored var showLogs: () -> Void = {}
    /// Restarts the local stack (e.g. to retry a failed sandbox image download).
    @ObservationIgnored var restartStack: () -> Void = {}
    /// Live first-run sandbox preparation state, observable through `StackController`.
    var sandboxPrep: SandboxPrepState? { stack()?.sandboxPrep }
    /// The server root this screen connects to (local stack or a remote Tailscale host).
    @ObservationIgnored var baseURL: () -> URL? = { nil }
    /// Opens or focuses a Custom App in its dedicated standalone window.
    @ObservationIgnored var openCustomAppWindow: ((String) -> Void)?
    /// Closes a standalone Custom App window if open (e.g. after deleting the app).
    @ObservationIgnored var closeCustomAppWindow: ((String) -> Void)?
    /// Replaces the current route in this tab's history (for automatic redirects).
    /// Falls back to `navigate(_:)` in contexts without a tab history stack.
    @ObservationIgnored var replaceRoute: ((String) -> Void)?
    @ObservationIgnored private let open: (String, Bool) -> Void
    /// False once the tab has swapped this screen out. See `detach()`.
    @ObservationIgnored private(set) var isAttached = true
    /// Returns whether this screen's tab is currently the active tab in its window.
    /// Defaults to `true` when unhosted (e.g. standalone windows or tests).
    @ObservationIgnored var isActiveTabCheck: (() -> Bool)?
    /// True while this screen is still attached to its tab and that tab is currently shown.
    var isActiveTab: Bool { isAttached && (isActiveTabCheck?() ?? true) }

    init(
        match: NativeRouteMatch,
        store: QueryStore,
        chatStreams: ChatStreamStore = ChatStreamStore(),
        open: @escaping (_ path: String, _ newTab: Bool) -> Void
    ) {
        self.match = match
        self.store = store
        self.chatStreams = chatStreams
        self.open = open
    }

    /// Pauses or resumes this tab's QueryStore observations when `TabContainerController` hides
    /// or reveals the tab, so background tabs never refetch on SSE hints until focused again.
    func setTabVisible(_ visible: Bool) {
        guard isAttached else { return }
        store.setActive(visible)
    }

    /// Cuts a swapped-out screen off from its tab. The screen keeps running until SwiftUI tears it
    /// down (its `onDisappear`, in-flight tasks, late redirects), and the tab's `ShellState` by then
    /// belongs to the next screen: without this, clearing its sidebar or publishing its chrome would
    /// overwrite the new screen's, and a late `navigate` would pull the tab away from where the
    /// person went.
    func detach() {
        isAttached = false
        store.releaseScope()
        isActiveTabCheck = nil
        onChromeChange = nil
        onSidebarViewChange = nil
        onInspectorViewChange = nil
        replaceRoute = nil
    }

    /// Opens an in-app path in this tab. Pass `replace: true` for automatic redirects so Back
    /// doesn't return to the redirecting route.
    func navigate(_ path: String, replace: Bool = false) {
        guard isAttached else { return }
        if replace, let replaceRoute {
            replaceRoute(path)
        } else {
            open(path, false)
        }
    }

    func openInNewTab(_ path: String) {
        guard isAttached else { return }
        open(path, true)
    }

    func openStandaloneCustomApp(slug: String) { openCustomAppWindow?(slug) }

    func closeStandaloneCustomApp(slug: String) { closeCustomAppWindow?(slug) }

    /// Shows a toast in the window; `onEvent` hears its action button, dismissal or timeout.
    func showToast(_ toast: ToastItemModel, onEvent: @escaping @MainActor (ToastEventKind) -> Void = { _ in }) {
        window()?.showNativeToast(toast, onEvent: onEvent)
    }

    func showShortcuts() { window()?.showShortcuts() }

    func showQuickLook(_ items: [QuickLookItem], index: Int? = nil) { window()?.showQuickLook(items: items, index: index) }

    func toggleQuickLook(_ items: [QuickLookItem], index: Int? = nil) { window()?.toggleQuickLook(items: items, index: index) }

    func openCommandPalette(_ request: CommandPaletteRequest? = nil) { window()?.openCommandPalette(request) }

    /// The window's undo manager, so ⌘Z (Edit ▸ Undo) undoes a screen's action.
    var undoManager: UndoManager? { window()?.window?.undoManager }

    /// Opens an http(s) link: routes GitHub PR links into Vesper's PR Review Workbench when enabled
    /// (unless `bypassPRWorkbench` is true or ⌥ is held), otherwise opens in Vesper's internal Browser
    /// when enabled (hold ⌥ to open in the system browser instead).
    func openExternal(_ href: String, bypassPRWorkbench: Bool = false) {
        guard let url = URL(string: href), url.scheme == "https" || url.scheme == "http" else { return }
        let optionHeld = NSEvent.modifierFlags.contains(.option)
        let win = window()
        let destination = PRWorkbenchLogic.resolveExternalURL(
            url,
            openPRsInWorkbench: !bypassPRWorkbench && (win?.app.settings.settings.deepLinks.openGitHubPRsInWorkbench ?? true),
            openLinksInBrowser: win?.app.browser.openExternalLinksInBrowser ?? false,
            optionHeld: optionHeld
        )
        switch destination {
        case .prWorkbench(let prPath):
            navigate(prPath)
        case .vesperBrowser(let target):
            win?.openInBrowser(target)
        case .systemBrowser(let target):
            NSWorkspace.shared.open(target)
        }
    }

    /// Resolves an API or media path relative to the active server `baseURL`, or returns an http(s) URL as-is.
    func resolvedURL(_ path: String) -> URL? {
        if let url = URL(string: path), let scheme = url.scheme?.lowercased(), scheme == "http" || scheme == "https" {
            return url
        }
        guard let base = baseURL() else { return nil }
        return URL(string: path, relativeTo: base)?.absoluteURL
    }

    /// Copies plain text to the system pasteboard without coupling SwiftUI views to AppKit.
    func copyToClipboard(_ text: String) {
        let pasteboard = NSPasteboard.general
        pasteboard.clearContents()
        pasteboard.setString(text, forType: .string)
    }

    /// Active keyboard modifiers (Command, Shift, Option) without coupling SwiftUI views to AppKit.
    var currentEventModifiers: EventModifiers {
        let flags = NSEvent.modifierFlags
        var modifiers: EventModifiers = []
        if flags.contains(.command) { modifiers.insert(.command) }
        if flags.contains(.shift) { modifiers.insert(.shift) }
        if flags.contains(.option) { modifiers.insert(.option) }
        return modifiers
    }

    /// The same screen with new parameters (e.g. another ticket) or a revisit to the same route:
    /// the screen keeps its state and observes `navigationToken` when it needs to refresh/scroll.
    func update(match: NativeRouteMatch) {
        if match != self.match { self.match = match }
        navigationToken &+= 1
    }
}

/// Hosts a tab's native screen over its web view.
@MainActor
final class NativeScreenHostController: NSViewController {
    let context: NativeScreenContext
    private let state: ShellState

    init(context: NativeScreenContext, state: ShellState) {
        self.context = context
        self.state = state
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { fatalError("not used") }

    override func loadView() {
        let hosting = NSHostingView(rootView: NativeScreenRoot(context: context, state: state))
        hosting.sizingOptions = []
        view = hosting
    }
}

/// Picks the screen for the route and gives it the page's theme: palette, text size, accent and the
/// page's own light/dark mode (which can differ from macOS's).
struct NativeScreenRoot: View {
    let context: NativeScreenContext
    let state: ShellState

    var body: some View {
        let theme = state.theme ?? ThemeTokens(mode: state.pageMode ?? .light)
        screen
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            .background(theme.palette.background)
            .foregroundStyle(theme.palette.text)
            .tint(theme.palette.accent)
            .environment(\.vesperTheme, theme)
            .environment(\.colorScheme, (state.pageMode ?? theme.mode) == .dark ? .dark : .light)
            .environment(context)
            .vesperTrackHostVisibility()
    }

    @ViewBuilder private var screen: some View {
        switch context.match.screen {
        case .home: HomeScreen()
        case .debugPlaceholder: DebugPlaceholderScreen()
        case .inbox: InboxConsolidatedRedirectView()
        case .mission: MissionControlScreen()
        case .library: LibraryScreen()
        case .browser: BrowserScreen()
        case .pdf: PDFScreen()
        case .markdownDebug: MarkdownDebugScreen()
        case .scenesDebug: ScenesDebugScreen()
        case .embedsDebug: ChatEmbedsDebugScreen()
        case .dev: DevScreen()
        case .http: HttpScreen()
        case .learn: LearnScreen()
        case .learnCourse: CourseScreen()
        case .scheduled: ScheduledScreen()
        case .reports: ReportsScreen()
        case .knowledge, .knowledgeGraph, .knowledgePage: KnowledgeScreen()
        case .workflows: WorkflowsScreen()
        case .workflowEditor: WorkflowEditorScreen()
        case .workflowRun: WorkflowRunScreen()
        case .chat, .chatDetail: ChatScreen()
        case .rootLanding, .appsRedirect: RootLandingScreen()
        case .setup: SetupScreen()
        case .spacesHome: SpacesHomeScreen()
        case .spaceNew: NewSpaceScreen()
        case .spaceDetail: SpaceScreen()
        case .artifactDetail: ArtifactDetailScreen()
        case .artifactReview: ArtifactReviewScreen()
        case .agentDetail: AgentDetailScreen()
        case .docEditor: DocEditorScreen()
        case .slidesEditor: SlidesEditorScreen()
        case .slidesPresent: SlidesPresentScreen()
        case .designEditor: DesignEditorScreen()
        case .designPresent: DesignPresentScreen()
        case .customApp: CustomAppScreen()
        case .printKnowledge: PrintKnowledgeScreen()
        case .printArtifact: PrintArtifactScreen()
        case .sheetDetail: SheetsScreen()
        case .calendar: CalendarScreen()
        case .maps: MapPlacesScreen()
        case .recorder: RecorderScreen()
        case .mail: MailScreen()
        case .evals: EvalsScreen()
        case .prWorkbench, .prWorkbenchDetail: PRWorkbenchScreen()
        case .warRoom, .warRoomDetail: WarRoomScreen()
        case .codegraph: CodeGraphScreen()
        case .dbStudio: DBStudioScreen()
        }
    }
}

/// `VESPER_NATIVE_DEBUG=1` (or `defaults write <bundle id> VesperNativeDebugScreens -bool YES`)
/// enables debug-only native screens such as /native-debug.
enum NativeDebug {
    static var isEnabled: Bool {
        ProcessInfo.processInfo.environment["VESPER_NATIVE_DEBUG"] == "1"
            || UserDefaults.standard.bool(forKey: "VesperNativeDebugScreens")
    }
}
