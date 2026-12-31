import AppKit
import VesperCore

/// macOS-only services attached to the same authenticated connection as GPUI.
@MainActor
final class Services {
    let directory: URL
    let preferences: SettingsStore
    weak var stack: StackController?
    var remote: Connection?
    let bonjour = CompanionBonjourAdvertiser()
    let shortcuts = GlobalShortcuts()
    var temporaryFiles: [URL] = []
    var toolsWindow: NSWindow?
    var vmWindow: NSWindow?
    var installerWindow: NSWindow?
    var observingMachines = false
    lazy var importer = ImportBackupFlow(aux: self)
    lazy var capture = QuickCaptureController(aux: self)
    lazy var screenshot = ScreenshotToChat(aux: self)
    lazy var tray = MenuBarController { [weak self] action in self?.perform(action) }
    var items: [InboxItem] = []
    var badgeCount = 0
    var updateInProgress = false
    var availableUpdate: UpdateInfo?
    var updateStage = ""
    var updateBytes: (received: Int64, total: Int64)?
    var exporting = false
    var settings: NativeSettings { preferences.settings }
    let store = QueryStore()
    var connection: Connection?
    var activeRemoteProfile: ServerProfile?
    var dataDirectory: URL { directory }
    var client: APIClient?
    var liveRuns: [RunSummary] = []
    var pausedByVesper = Set<String>()
    let notifications = NotificationPresenter()
    private let eventStream = EventStream()
    private let inboxMonitor = InboxMonitor()
    private let runMonitor = RunMonitor()
    private var wispTrayTask: Task<Void, Never>?
    private(set) var wispTray: WispTray = .unavailable
    /// Live macOS FSEvents watcher for mounted two-way Knowledge local folders.
    let folderSyncWatcher = FolderSyncWatcher()
    /// Supervises local desktop-hosted MCP plugin processes over `/api/v1/desktop-plugins/ws`.
    let desktopPluginSupervisor = DesktopPluginSupervisor()
    /// Supervises an optional outbound local microVM runner contributed to an active remote server profile.
    var contributedRunnerSupervisor = ContributedRunnerSupervisor()
    /// Passive macOS active-call + Calendar detector prompting bot-free local recording.
    let callDetectorWatcher = CallDetectorWatcher()
    lazy var power = PowerController(hooks: PowerController.Hooks(
        settings: { [weak self] in self?.settings.power ?? NativeSettings.Power() },
        liveRuns: { [weak self] in self?.liveRuns ?? [] },
        client: { [weak self] in self?.client },
        pause: { [weak self] runs in await self?.pauseRuns(runs) },
        resume: { [weak self] in await self?.resumeRuns() },
        refreshRuns: { [weak self] in await self?.runMonitor.refreshNow() },
        notice: { [weak self] title, body in self?.notifications.notice(title: title, body: body, target: .href("/chat"), silent: true) },
        noticeChanged: {},
        batteryStateChanged: { [weak self] onBattery in self?.handleBatteryStateChanged(onBattery) }))

    init(directory: URL) {
        self.directory = directory
        preferences = SettingsStore(dataDirectory: directory)
        configureSystemUI()
        notifications.onOpen = { [weak self] alert in self?.openHref(alert.href) }
        notifications.onOpenHref = { [weak self] href in self?.openHref(href) }
        notifications.onOpenCustomApp = { [weak self] slug in self?.openHref("/apps/"+slug) }
        notifications.onShowLogs = { [weak self] in self?.openHref("/settings/server") }
        notifications.onDecide = { [weak self] alert, decision in Task { await self?.decide(alert, decision) } }
        notifications.onReply = { [weak self] alert, text in Task { await self?.reply(alert, text) } }
        notifications.start()

        eventStream.onEvent = { [weak self] type in
            self?.inboxMonitor.handleServerEvent(type)
            self?.runMonitor.handleServerEvent(type)
            // Vesper queued a change for Apple Calendar or Reminders.
            if type.hasPrefix("calendar") { EventKitBridge.shared.syncSoon() }
            if type == "connectors.updated" || type.hasPrefix("connectors") {
                self?.store.invalidate(QueryInvalidation(resources: ["connectors"]))
            }
        }
        eventStream.onServerEvent = { [weak self] event in
            self?.store.handle(event)
        }

        eventStream.onReconnect = { [weak self] in
            self?.store.invalidate(QueryInvalidation(prefixes: [[]]))
            Task { @MainActor [weak self] in
                await self?.inboxMonitor.refreshNow()
                await self?.runMonitor.refreshNow()
            }
        }
        inboxMonitor.onBadgeChange = { [weak self] _, count in
            self?.badgeCount = count
            self?.refreshTray()
        }
        inboxMonitor.onItems = { [weak self] items in
            self?.items = items
            self?.refreshTray()
        }
        inboxMonitor.onAlert = { [weak self] alert in self?.showAlert(alert) }
        runMonitor.onFinished = { [weak self] alert in self?.showAlert(alert) }
        runMonitor.onSnapshot = { [weak self] runs in
            guard let self, runs != liveRuns else { return }
            liveRuns = runs
            PowerLogic.prunePausedSet(&pausedByVesper, live: runs)
            power.update()
            refreshTray()
        }


        power.start()
    }

    func disconnect() {
        capture.close()
        wispTrayTask?.cancel()
        wispTrayTask = nil
        wispTray = .unavailable
        shortcuts.setWispEnabled(false, settings: settings)
        eventStream.stop()
        folderSyncWatcher.stop()
        desktopPluginSupervisor.stop()
        EventKitBridge.shared.stopObserving()
        callDetectorWatcher.stop()
        inboxMonitor.stop()
        runMonitor.stop()
        liveRuns = []
        power.reset()
        client = nil
        store.setClient(nil)
        refreshTray()
    }

    func connect(url: URL, auth: APIAuth, profile: ServerProfile?) {
        disconnect()
        let client = makeRemoteAPIClient(baseURL: url, auth: auth, tlsPin: profile?.tlsPinSha256)
        connection = Connection(baseURL: url, auth: auth, profileId: profile?.id)
        activeRemoteProfile = profile
        remote = profile.map { Connection(baseURL: url, auth: auth, profileId: $0.id) }
        self.client = client
        refreshTray()
        store.setClient(client, namespace: profile?.id ?? "local")
        if let profile, profile.kind == .remoteServer {
            Task { await contributedRunnerSupervisor.reconcile(profile: profile, client: client, dataDirectory: directory, onBattery: power.onBattery) }
        }
        eventStream.start(client: client)
        folderSyncWatcher.onWatchedPathsChanged = { [weak self] paths in
            self?.desktopPluginSupervisor.updateWorktreePaths(paths)
        }
        folderSyncWatcher.start(client: client, store: store)
        let pluginAuth = Self.desktopPluginCredentials(for: auth)
        desktopPluginSupervisor.start(
            baseURL: url,
            sessionCookie: pluginAuth.sessionCookie,
            bearerToken: pluginAuth.bearerToken,
            worktreePathsProvider: { [:] }
        )
        EventKitBridge.shared.startBackgroundSync(using: client)
        callDetectorWatcher.start(client: client) { [weak self] call in
            guard let self else { return }
            let href = CallDetectorWatcher.recorderHref(for: call)
            self.notifications.notice(
                title: "Meeting detected: \(call.suggestedTitle)",
                body: "Click to record locally with Live Meeting Co-Pilot (\(call.appName)).",
                target: .href(href),
                silent: false
            )
        }
        Task { @MainActor [weak self] in
            guard let self else { return }
            let queue = OfflineActionQueue(fileURL: directory.appendingPathComponent("cache/offline-queue.json"))
            _ = await queue.flush(using: client)
        }
        inboxMonitor.start(client: client)
        runMonitor.start(client: client)
        // Settings changes need a poll because some supported servers don't publish a background-task event.
        wispTrayTask = Task { [weak self] in
            while !Task.isCancelled {
                let snapshot = await WispTray.load(client)
                guard !Task.isCancelled, let self else { return }
                if wispTray != snapshot {
                    wispTray = snapshot
                    shortcuts.setWispEnabled(snapshot.isEnabled, settings: settings)
                    refreshTray()
                }
                try? await Task.sleep(for: .seconds(20))
            }
        }
    }
    private func openHref(_ href: String) { DesktopHost.emit(["open": href]) }

    func handleBatteryStateChanged(_ onBattery: Bool) {
        Task { @MainActor [weak self] in
            await self?.contributedRunnerSupervisor.handleBatteryStateChanged(onBattery: onBattery)
        }
    }

    func updateActiveRemoteProfileMetadata(_ profile: ServerProfile) {
        if activeRemoteProfile?.id == profile.id { activeRemoteProfile = profile }
    }

    func updateContributedRunnerSettings(profile: ServerProfile) async {
        guard activeRemoteProfile?.id == profile.id else { return }
        await contributedRunnerSupervisor.updateContributionSettings(
            profile: profile,
            client: client,
            dataDirectory: directory,
            onBattery: power.onBattery
        )
    }
    static func desktopPluginCredentials(for auth: APIAuth) -> (sessionCookie: String?, bearerToken: String?) {
        switch auth {
        case .cookie(let token):
            return (token, nil)
        case .bearer(let token):
            return (nil, token)
        }
    }
    private func showAlert(_ alert: DesktopAlert) {
        let policy = settings.notifications
        guard NotificationLogic.shouldShowAlert(alert, policy, now: Date()) else { return }
        notifications.show(alert, policy: policy)
    }
    private func decide(_ alert: DesktopAlert, _ decision: NotificationLogic.Decision) async {
        guard let call = NotificationLogic.decisionRequest(alert, decision) else { return openHref(alert.href) }
        if decision == .approve, let scope = NotificationLogic.touchIdScopeForKind(alert.kind) {
            guard await TouchID.confirm(settings.touchId, scope: scope) else {
                notifications.notice(title: "Not approved", body: "Touch ID wasn't confirmed. Open Vesper to decide.", target: .href(alert.href), silent: true)
                return
            }
        }
        let verb = decision == .approve ? "approve" : "decline"
        guard let client else {
            notifications.notice(title: "Couldn't \(verb)", body: "Open Vesper to decide.", target: .href(alert.href))
            return
        }
        do {
            try await client.send(call)
            await inboxMonitor.refreshNow()
        } catch {
            notifications.notice(title: "Couldn't \(verb)", body: Self.message(error, fallback: "Open Vesper to decide."), target: .href(alert.href))
        }
    }

    private func reply(_ alert: DesktopAlert, _ text: String) async {
        openHref(alert.href)
    }

    private static func message(_ error: Error, fallback: String) -> String {
        (error as? APIError)?.userMessage ?? fallback
    }

    // MARK: Runs: pause / resume

    func pauseRuns(_ runs: [RunSummary]) async {
        guard let client else { return }
        await withTaskGroup(of: String?.self) { group in
            for run in runs {
                group.addTask { await Self.post(client, "/api/v1/runs/\(run.id)/pause", id: run.id) }
            }
            for await id in group { if let id { pausedByVesper.insert(id) } }
        }
        await runMonitor.refreshNow()
    }

    func resumeRuns() async {
        guard let client else { return }
        await runMonitor.refreshNow()
        let ids = PowerLogic.runsToResume(pausedByVesper: pausedByVesper, live: liveRuns)
        await withTaskGroup(of: String?.self) { group in
            for id in ids {
                group.addTask { await Self.post(client, "/api/v1/runs/\(id)/resume", id: id) }
            }
            for await id in group { if let id { pausedByVesper.remove(id) } }
        }
        await runMonitor.refreshNow()
    }

    /// POSTs an empty body; the run id back on success.
    private nonisolated static func post(_ client: APIClient, _ path: String, id: String) async -> String? {
        do {
            try await client.send(APICall(path: path, body: [:]))
            return id
        } catch {
            return nil
        }
    }

}
func makeRemoteAPIClient(baseURL: URL, auth: APIAuth, tlsPin: String?) -> APIClient {
    if let pin = tlsPin, !pin.isEmpty {
        let timeouts = ccCompConnectionSessionTimeouts()
        let pinnedSession = CompanionTLSPinning.makePinnedSession(
            fingerprintSHA256: pin,
            timeoutForRequest: TimeInterval(timeouts.apiRequestSecs),
            timeoutForResource: TimeInterval(timeouts.apiResourceSecs)
        )
        return APIClient(
            baseURL: baseURL,
            auth: auth,
            transport: APIClient.transport(session: pinnedSession)
        )
    }
    return APIClient(baseURL: baseURL, auth: auth)
}
