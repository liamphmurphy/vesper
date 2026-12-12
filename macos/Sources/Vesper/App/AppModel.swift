import AppKit
import Observation
import VesperCore

/// A signed-in connection to the Vesper server the windows load pages from.
struct Connection: Sendable, Equatable {
    var baseURL: URL
    var auth: APIAuth
    var profileId: String?

    var sessionToken: String { auth.rawToken }

    init(baseURL: URL, auth: APIAuth, profileId: String? = nil) {
        self.baseURL = baseURL
        self.auth = auth
        self.profileId = profileId
    }

    init(baseURL: URL, sessionToken: String, profileId: String? = nil) {
        self.baseURL = baseURL
        self.auth = Self.resolveAuth(for: sessionToken)
        self.profileId = profileId
    }

    static func resolveAuth(for sessionToken: String) -> APIAuth {
        if sessionToken.hasPrefix("vcd_") || sessionToken.hasPrefix("vcmp_") {
            return .bearer(sessionToken)
        }
        return .cookie(sessionToken)
    }
}

struct RemoteBootTarget: Equatable {
    let profile: ServerProfile
    let endpointURL: URL
    let token: String
}

/// App-wide state: the stack, the connection, the open windows and the closed-tab stack.
@MainActor
@Observable
final class AppModel {
    let dataDirectory: URL
    /// nil in the dev bypass (VESPER_DEV_BASE_URL + VESPER_DEV_SESSION_TOKEN).
    private(set) var stack: StackController?
    /// nil until the stack is ready and signed in (or a remote server profile is activated).
    private(set) var connection: Connection?
    /// Non-nil while connected to a `.remoteServer` or `.pairedCompanion` profile instead of the embedded local Mac stack.
    private(set) var activeRemoteProfile: ServerProfile?

    var isUsingRemoteProfile: Bool { activeRemoteProfile != nil }

    @ObservationIgnored var profilesController: MacServerProfilesController = .shared
    @ObservationIgnored var openWindowsAutomatically = true
    @ObservationIgnored var startStackOverride: (@MainActor () async -> StackSession?)?
    @ObservationIgnored var stopStackOverride: (@MainActor () async -> Void)?

    @ObservationIgnored private(set) var windows: [MainWindowController] = []
    @ObservationIgnored private var closedTabs = ClosedTabStack()
    @ObservationIgnored private var saveTask: Task<Void, Never>?
    @ObservationIgnored private var cookieInstalledFor: Connection?
    @ObservationIgnored private var restoringSession = false
    @ObservationIgnored var playgroundPorts = defaultPlaygroundPorts
    /// The layout windows are built in right now (the setting, once applied).
    @ObservationIgnored private(set) var compactLayout = false
    @ObservationIgnored private weak var lastKey: MainWindowController?
    /// Menu/tray/Dock actions; they forward to `system` and `aux`.
    @ObservationIgnored lazy var actions: AppActions = DefaultAppActions(app: self)
    /// Native settings (config.json "native"), shared by every subsystem.
    let settings: SettingsStore
    /// Menu bar, notifications, Dock, power, Touch ID, workspace menu, logs, quit policy.
    @ObservationIgnored lazy var system = SystemServices(app: self)
    /// Which in-app paths tabs draw natively (docs/dev/native-mac-app.md, "Native screens").
    @ObservationIgnored lazy var nativeRoutes = NativeRouteRegistry.standard(debug: NativeDebug.isEnabled)
    /// Settings, Quick Capture, Screenshot, files in, Import Backup, backups, updates, login item.
    @ObservationIgnored lazy var aux = AuxWindows(app: self)
    @ObservationIgnored private var appearanceMonitor: AppearanceMonitor?

    var sessionFileURL: URL { SessionStore.fileURL(dataDirectory: dataDirectory) }

    init(dataDirectory: URL, stack: StackController?, devConnection: Connection?) {
        self.dataDirectory = dataDirectory
        self.settings = SettingsStore(dataDirectory: dataDirectory)
        self.stack = stack
        self.connection = devConnection
        AvatarImages.shared.connection = devConnection
        compactLayout = settings.settings.tabs.layout == .compact
        appearanceMonitor = AppearanceMonitor { [weak self] in self?.broadcastAppearance() }
        track({ [weak self] in self?.settings.settings.tabs.layout }) { [weak self] layout in
            if let layout { self?.applyLayout(layout) }
        }
        if let stack {
            track({ [weak self] () -> (StackSession?, Bool) in
                (stack.session, self?.activeRemoteProfile != nil)
            }, apply: { [weak self] session, usingRemote in
                guard let self, !usingRemote else { return }
                self.setConnection(session.map { Connection(baseURL: $0.baseURL, sessionToken: $0.sessionToken, profileId: "local") })
            })
        }
    }

    func effectiveTheme(system: (accent: String, mode: ColorMode) = AppearanceMonitor.current()) -> ThemeTokens {
        PaletteTokens.themeTokens(for: settings.settings.effectiveAppearance, systemColorMode: system.mode, systemAccent: system.accent)
    }

    func currentAppearanceCommand(system: (accent: String, mode: ColorMode) = AppearanceMonitor.current()) -> NativeCommand {
        let pref = settings.settings.effectiveAppearance
        let resolvedMode = pref.effectiveColorMode(system: system.mode)
        return .appearance(accent: system.accent, mode: resolvedMode, themePref: pref.mode, settingsJson: pref.webAppearanceJSON())
    }

    func broadcastAppearance(system: (accent: String, mode: ColorMode)? = nil) {
        let sys = system ?? AppearanceMonitor.current()
        let cmd = currentAppearanceCommand(system: sys)
        let theme = effectiveTheme(system: sys)
        for controller in windows where !controller.retired {
            for tab in controller.tabs.list.items where tab.kind == .vesper {
                tab.state.theme = theme
                tab.state.pageMode = theme.mode
            }
            controller.applyAppearanceCommand(cmd)
        }
        aux.commandPalette.sendAppearance(cmd)
        aux.broadcastAppearanceToCustomAppWindows(cmd)
    }

    @discardableResult
    func handleSettingsPath(_ rawPath: String, from window: NSWindow? = nil) -> Bool {
        guard let dest = SettingsRouteResolver.resolve(rawPath) else { return false }
        switch dest {
        case .pane:
            aux.openSettings(destination: dest)
        }
        return true
    }

    // MARK: Connection & Server Profiles

    /// Checks whether the saved active profile in `MacServerProfilesController` is a remote or paired
    /// profile with both a valid endpoint URL and a Keychain bearer token, so launch can skip starting
    /// the local embedded Postgres + microVM stack.
    func resolveRemoteBootTarget() -> RemoteBootTarget? {
        let profileStore = profilesController.store(dataDirectory: dataDirectory)
        guard let active = profileStore.activeProfile,
              active.kind == .remoteServer || active.kind == .pairedCompanion,
              let endpointURL = MacServerProfilesController.resolveBootEndpointURL(for: active),
              let token = profilesController.loadBearerToken(for: active.id, dataDirectory: dataDirectory),
              !token.isEmpty
        else {
            return nil
        }
        return RemoteBootTarget(profile: active, endpointURL: endpointURL, token: token)
    }

    /// Boots against the saved active server profile: activates the remote profile without booting
    /// the embedded stack when eligible, otherwise starts the embedded local stack.
    /// Returns `true` when booted directly into a remote profile.
    @discardableResult
    func bootSavedProfileOrStartStack() async -> Bool {
        if let remote = resolveRemoteBootTarget() {
            vlog("boot: active remote profile \(remote.profile.id) (\(remote.endpointURL.absoluteString)); skipping embedded stack")
            await activateRemoteProfile(
                remote.profile,
                endpointURL: remote.endpointURL,
                token: remote.token,
                stopEmbeddedStack: false
            )
            return true
        }
        if let override = startStackOverride {
            if let session = await override() {
                setConnection(Connection(baseURL: session.baseURL, sessionToken: session.sessionToken, profileId: "local"))
            }
        } else {
            await stack?.start()
        }
        return false
    }

    func updateActiveRemoteProfileMetadata(_ updated: ServerProfile) {
        if activeRemoteProfile?.id == updated.id {
            activeRemoteProfile = updated
        }
    }

    /// Switches back to the embedded local Mac stack: stops any contributed runner, boots the local
    /// `StackController` if it is not running yet, and repoints `connection` + `QueryStore` to `"local"`.
    func activateEmbeddedProfile() async {
        await system.contributedRunnerSupervisor.stop()
        activeRemoteProfile = nil

        let profileStore = profilesController.store(dataDirectory: dataDirectory)
        if let embedded = profileStore.profiles.first(where: { $0.kind == .embeddedMac }) {
            _ = try? profileStore.selectProfile(id: embedded.id)
        }

        AppStateFile.update(dataDirectory: dataDirectory) { state in
            state["activeServerProfileId"] = "local"
        }

        let resolvedSession: StackSession?
        if let override = startStackOverride {
            resolvedSession = await override()
        } else {
            if stack?.session == nil {
                await stack?.start()
            }
            resolvedSession = stack?.session
        }

        let nextConn = resolvedSession.map {
            Connection(baseURL: $0.baseURL, sessionToken: $0.sessionToken, profileId: "local")
        }
        setConnection(nextConn)

        if let nextConn {
            let localClient = APIClient(baseURL: nextConn.baseURL, auth: nextConn.auth)
            profileStore.activateConnection(
                client: localClient,
                endpointURL: nextConn.baseURL,
                transport: .local,
                namespace: "local"
            )
        }
    }

    /// Switches the Mac app to a remote or paired server profile, optionally stopping the embedded
    /// local stack, repointing `connection` + `QueryStore` namespace, and reconciling any contributed
    /// local runner.
    func activateRemoteProfile(
        _ profile: CrServerProfile,
        endpointURL: URL,
        token: String,
        stopEmbeddedStack: Bool = true
    ) async {
        activeRemoteProfile = profile

        if stopEmbeddedStack {
            if let override = stopStackOverride {
                await override()
            } else {
                await stack?.stop()
            }
        }

        let profileStore = profilesController.store(dataDirectory: dataDirectory)
        _ = try? profileStore.upsertProfile(profile, setActive: true)

        AppStateFile.update(dataDirectory: dataDirectory) { state in
            state["activeServerProfileId"] = profile.id
        }

        let nextConn = Connection(baseURL: endpointURL, sessionToken: token, profileId: profile.id)
        setConnection(nextConn)

        let remoteClient = makeRemoteAPIClient(
            baseURL: endpointURL,
            auth: nextConn.auth,
            tlsPin: profile.tlsPinSha256
        )
        profileStore.activateConnection(
            client: remoteClient,
            endpointURL: endpointURL,
            transport: MacServerProfilesController.inferredTransport(for: endpointURL),
            namespace: profile.id
        )

        await system.reconcileContributedRunner(profile: profile)
    }

    private func setConnection(_ new: Connection?) {
        guard new != connection else { return }
        connection = new
        AvatarImages.shared.connection = new
        aux.quickLook.connection = new
        system.syncConnection(new)
        guard let new else { return }
        let shouldOpenWindows = openWindowsAutomatically
        Task {
            await installCookieIfNeeded(new)
            aux.commandPalette.connect(new)
            aux.connectCustomAppWindows(new)
            for window in windows { window.connect(new) }
            if shouldOpenWindows && windows.isEmpty { restoreOrOpenFirstWindow() }
        }
    }

    func installCookieIfNeeded(_ conn: Connection) async {
        guard case .cookie(let token) = conn.auth else { return }
        guard cookieInstalledFor != conn else { return }
        cookieInstalledFor = conn
        await WebViewFactory.installSessionCookie(baseURL: conn.baseURL, token: token)
    }

    // MARK: Windows

    /// Login launch with "start in the menu bar": the first automatic window open is skipped; the
    /// menu bar item, the Dock and deep links still open windows.
    @ObservationIgnored var startHidden = false

    /// At launch: restore session.json tabs, or one window at "/".
    func restoreOrOpenFirstWindow() {
        guard windows.isEmpty else { return }
        if startHidden { return }
        let saved = SessionStore.load(from: sessionFileURL)
        restoringSession = true
        defer { restoringSession = false }
        let plan = shSessionPlanRestore(
            savedTabs: saved.tabs,
            savedActiveIndex: Int64(saved.activeIndex),
            serverUrl: connection?.baseURL.absoluteString,
            playgroundPorts: playgroundPorts.map { UInt16($0) }
        )
        let paths = plan.paths
        let active = Int(plan.activeIndex)
        let tabs = paths.map { makeTab(kind: .vesper, path: $0) }
        var created: [MainWindowController]
        if compactLayout {
            created = [makeWindow(tabs: tabs, active: active)]
            if let splitLayout = saved.splitLayout {
                created[0].restoreSplitLayout(splitLayout, focusedLeafIndex: saved.focusedSplitLeafIndex)
            }
        } else {
            created = tabs.map { makeWindow(tabs: [$0]) }
            for (prev, c) in zip(created, created.dropFirst()) { prev.window?.addTabbedWindow(c.window!, ordered: .above) }
        }
        if let bounds = saved.bounds { created[0].apply(bounds: bounds) }
        let front = compactLayout ? created[0] : created[active]
        for c in created where c !== front { c.window?.orderFront(nil) }
        front.showWindow(nil)
        front.window?.makeKeyAndOrderFront(nil)
        if let conn = connection { Task { await installCookieIfNeeded(conn); tabs.forEach { $0.connect(conn) } } }
        Task { @MainActor [weak self] in self?.debugOpenTabs() }
    }

    /// A tab with its own page, state and bridge, not yet in any window.
    func makeTab(kind: WindowKind, path: String) -> WebContentController {
        startHidden = false
        let state = ShellState()
        let theme = effectiveTheme()
        state.theme = theme
        state.pageMode = theme.mode
        let tab = WebContentController(app: self, kind: kind, state: state, path: path)
        if let conn = connection, !restoringSession { tab.connect(conn) }
        return tab
    }

    @discardableResult
    func makeWindow(tabs: [WebContentController], active: Int = 0) -> MainWindowController {
        let controller = MainWindowController(app: self, compact: compactLayout, tabs: tabs, activeIndex: active)
        windows.append(controller)
        scheduleSessionSave()
        return controller
    }

    /// Opens a Vesper page in a new tab next to `window`, or in a new window if there is none.
    func openVesperTab(path: String, nextTo window: NSWindow?) {
        if handleSettingsPath(path, from: window) { return }
        place(makeTab(kind: .vesper, path: path), nextTo: window)
    }

    func openPlayground(url: URL, nextTo window: NSWindow?) {
        place(makeTab(kind: .playground, path: url.absoluteString), nextTo: window)
    }

    /// The window a new tab joins in the compact layout: the one it was opened from, else the key one.
    private func compactTarget(nextTo window: NSWindow?) -> MainWindowController? {
        if let c = window?.windowController as? MainWindowController, c.compact, !c.retired { return c }
        if let c = NSApp.keyWindow?.windowController as? MainWindowController, c.compact, !c.retired { return c }
        return windows.last { $0.compact && !$0.retired }
    }

    private func place(_ tab: WebContentController, nextTo window: NSWindow?) {
        if compactLayout {
            if let target = compactTarget(nextTo: window) {
                target.addTab(tab)
                target.showWindow(nil)
                target.window?.makeKeyAndOrderFront(nil)
            } else {
                let controller = makeWindow(tabs: [tab])
                controller.showWindow(nil)
                controller.window?.makeKeyAndOrderFront(nil)
            }
            return
        }
        let controller = makeWindow(tabs: [tab])
        if let new = controller.window, let window = window ?? NSApp.keyWindow,
           window.tabbingIdentifier == new.tabbingIdentifier, window !== new {
            window.addTabbedWindow(new, ordered: .above)
        }
        controller.showWindow(nil)
        controller.window?.makeKeyAndOrderFront(nil)
    }

    func newWindow() {
        let controller = makeWindow(tabs: [makeTab(kind: .vesper, path: "/")])
        if compactLayout {
            if let key = NSApp.keyWindow, key.windowController is MainWindowController, let window = controller.window {
                window.setFrameTopLeftPoint(NSPoint(x: key.frame.minX + 28, y: key.frame.maxY - 28))
            }
        } else {
            controller.window?.tabbingMode = .disallowed
        }
        controller.showWindow(nil)
        controller.window?.makeKeyAndOrderFront(nil)
        if !compactLayout { controller.window?.tabbingMode = .preferred }
    }

    /// ⌘T and the tab bars' +: always opens a new Home tab.
    func openNewTab(from window: NSWindow?) {
        openVesperTab(path: "/home", nextTo: window)
    }

    /// ⌘⇧T: a new tab at the page the current tab shows (a Knowledge page, a chat, a filtered
    /// list), so the person carries on from where they are. Home only when no window is open to
    /// copy from.
    func openNewTabFromCurrentPage(from window: NSWindow?) {
        let current = ((window ?? NSApp.keyWindow)?.windowController as? MainWindowController)?.content
        if let current, let copy = makeCopy(of: current) {
            place(copy, nextTo: window)
        } else {
            openVesperTab(path: "/home", nextTo: window)
        }
    }

    func duplicateTab(_ tab: WebContentController, in host: MainWindowController) {
        guard let copy = makeCopy(of: tab),
              let index = host.tabs.list.items.firstIndex(where: { $0 === tab }) else { return }
        host.addTab(copy, at: index + 1)
    }

    /// Creates a companion tab when splitting a shell pane (`⌘D` / `⇧⌘D`).
    func makeSplitCompanionTab(for tab: WebContentController) -> WebContentController {
        makeCopy(of: tab) ?? makeTab(kind: .vesper, path: DockModel.newChatHref())
    }

    /// A fresh tab at `tab`'s page: its Vesper path with the query, or its playground URL.
    /// Nil for a playground that never loaded.
    private func makeCopy(of tab: WebContentController) -> WebContentController? {
        switch tab.kind {
        case .vesper: return makeTab(kind: .vesper, path: tab.pendingPath)
        case .playground:
            guard let url = tab.currentURLString else { return nil }
            return makeTab(kind: .playground, path: url)
        }
    }

    /// Compact layout: the tab, page and all, becomes its own window.
    func moveTabToNewWindow(_ tab: WebContentController, from host: MainWindowController) {
        guard host.compact, host.tabs.list.count > 1, host.detachTab(tab) != nil else { return }
        let controller = makeWindow(tabs: [tab])
        if let from = host.window, let window = controller.window {
            window.setFrame(from.frame.offsetBy(dx: 28, dy: -28), display: false)
        }
        controller.showWindow(nil)
        controller.window?.makeKeyAndOrderFront(nil)
    }

    /// Compact layout: every other window's tabs join this window, in order.
    func mergeAllWindows(into target: MainWindowController) {
        guard target.compact else { return }
        for other in windows where other !== target && other.compact && !other.retired {
            for tab in other.detachAllTabs() { target.addTab(tab, at: target.tabs.list.count, select: false) }
            other.retire()
        }
        target.window?.makeKeyAndOrderFront(nil)
    }

    var compactWindowCount: Int { windows.filter { $0.compact && !$0.retired }.count }

    func reopenClosedTab(nextTo window: NSWindow?) {
        guard let raw = closedTabs.pop(), let base = connection?.baseURL else { return }
        switch classifyNavigation(raw, serverURL: base.absoluteString, playgroundPorts: playgroundPorts) {
        case .vesper:
            if let url = URL(string: raw) {
                var path = url.path.isEmpty ? "/" : url.path
                if let q = url.query { path += "?" + q }
                openVesperTab(path: path, nextTo: window)
            }
        case .playground:
            if let url = URL(string: raw) { openPlayground(url: url, nextTo: window) }
        default: break
        }
    }

    var keyController: MainWindowController? {
        (NSApp.keyWindow?.windowController as? MainWindowController)
            ?? (NSApp.mainWindow?.windowController as? MainWindowController)
            ?? windows.first
    }

    func windowClosed(_ controller: MainWindowController) {
        windows.removeAll { $0 === controller }
        scheduleSessionSave()
    }

    func recordClosed(url: String?) {
        if let url { closedTabs.push(url) }
        scheduleSessionSave()
    }

    func noteKey(_ controller: MainWindowController) {
        lastKey = controller
        scheduleSessionSave()
    }

    var canReopenClosedTab: Bool { closedTabs.size > 0 }

    // MARK: Session

    func scheduleSessionSave() {
        guard !restoringSession else { return }
        saveTask?.cancel()
        saveTask = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(600))
            guard !Task.isCancelled else { return }
            self?.saveSessionNow()
        }
    }

    func saveSessionNow() {
        saveTask?.cancel()
        let ref = (NSApp.keyWindow?.windowController as? MainWindowController) ?? windows.first
        guard let refWindow = ref?.window, let ref else { return }
        let urls: [String?]
        let active: Int
        if ref.compact {
            let tabs = ref.tabs.list.items
            urls = tabs.map { $0.kind == .vesper ? $0.currentURLString : nil }
            active = ref.tabs.list.activeIndex
        } else {
            let group = (refWindow.tabbedWindows ?? [refWindow]).compactMap { $0.windowController as? MainWindowController }
            urls = group.map { $0.kind == .vesper ? $0.currentURLString : nil }
            active = group.firstIndex { $0 === ref } ?? 0
        }
        guard var state = sessionState(urls: urls, activeIndex: active, bounds: ref.currentBounds()) else { return }
        if ref.compact, let split = ref.savedSplitLayout() {
            state.splitLayout = split.node
            state.focusedSplitLeafIndex = split.focusedLeafIndex
        }
        do { try SessionStore.save(state, to: sessionFileURL) } catch { vlog("session save failed: \(error)") }
    }

    // MARK: Layout

    /// Rebuilds the open windows in the other tab layout. The tabs themselves (pages, history,
    /// sidebar models) move to the new windows as they are, so nothing reloads; order, active tab and
    /// window frames carry over.
    private func applyLayout(_ layout: TabLayout) {
        let compact = layout == .compact
        guard compact != compactLayout else { return }
        compactLayout = compact
        let old = windows.filter { !$0.retired }
        vlog("tab layout -> \(layout.rawValue), \(old.count) window(s)")
        guard !old.isEmpty else { return }

        struct Group {
            var tabs: [WebContentController]
            var active: Int
            var frame: NSRect
            var isLast: Bool
        }
        var groups: [Group] = []
        let last = lastKey.flatMap { old.contains($0) ? $0 : nil } ?? old.last
        if compact {
            var seen = Set<ObjectIdentifier>()
            for w in old where !seen.contains(ObjectIdentifier(w)) {
                guard let window = w.window else { continue }
                let members = (window.tabbedWindows ?? [window]).compactMap { $0.windowController as? MainWindowController }
                members.forEach { seen.insert(ObjectIdentifier($0)) }
                let selected = window.tabGroup?.selectedWindow?.windowController as? MainWindowController ?? w
                groups.append(Group(tabs: members.map(\.content), active: members.firstIndex { $0 === selected } ?? 0,
                                    frame: selected.window?.frame ?? window.frame, isLast: members.contains { $0 === last }))
            }
        } else {
            for w in old {
                guard let window = w.window else { continue }
                groups.append(Group(tabs: w.tabs.list.items, active: w.tabs.list.activeIndex, frame: window.frame, isLast: w === last))
            }
        }
        let ordered = shSessionOrderTabGroups(groups: groups.enumerated().map { idx, g in
            ShTabGroupLayoutEntry(groupId: String(idx), activeIndex: UInt32(max(0, g.active)), isLastKey: g.isLast)
        })
        groups = ordered.compactMap { Int($0.groupId).map { groups[$0] } }

        restoringSession = true
        defer { restoringSession = false; scheduleSessionSave() }
        old.forEach { _ = $0.detachAllTabs() }
        var shown: [(front: MainWindowController, all: [MainWindowController])] = []
        for g in groups {
            if compact {
                let c = makeWindow(tabs: g.tabs, active: g.active)
                c.window?.setFrame(g.frame, display: false)
                shown.append((c, [c]))
            } else {
                let cs = g.tabs.map { makeWindow(tabs: [$0]) }
                for c in cs { c.window?.setFrame(g.frame, display: false) }
                for (prev, c) in zip(cs, cs.dropFirst()) { prev.window?.addTabbedWindow(c.window!, ordered: .above) }
                shown.append((cs[min(g.active, cs.count - 1)], cs))
            }
        }
        let keyWasMain = NSApp.keyWindow?.windowController is MainWindowController
        for (i, entry) in shown.enumerated() {
            for c in entry.all where c !== entry.front { c.window?.orderFront(nil) }
            entry.front.showWindow(nil)
            if i == shown.count - 1 && keyWasMain { entry.front.window?.makeKeyAndOrderFront(nil) } else { entry.front.window?.orderFront(nil) }
        }
        old.forEach { $0.retire() }
    }

    // MARK: Debugging

    /// Debug only (VESPER_DEBUG=1): VESPER_DEBUG_OPEN_TABS=/a,/b opens those tabs once the first window is up;
    /// VESPER_DEBUG_LAYOUT_AFTER=<seconds> flips the tab layout setting after that long.
    private func debugOpenTabs() {
        guard debugLoggingEnabled else { return }
        let env = ProcessInfo.processInfo.environment
        if let list = env["VESPER_DEBUG_OPEN_TABS"] {
            for path in list.split(separator: ",") { openVesperTab(path: String(path), nextTo: nil) }
        }
        if let secs = env["VESPER_DEBUG_LAYOUT_AFTER"].flatMap(Double.init) {
            Task { [weak self] in
                try? await Task.sleep(for: .seconds(secs))
                self?.aux.update { $0.tabs.layout = $0.tabs.layout == .compact ? .separate : .compact }
            }
        }
    }
}
