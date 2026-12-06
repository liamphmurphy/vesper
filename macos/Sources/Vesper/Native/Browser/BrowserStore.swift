import AppKit
import Foundation
import Observation
import VesperCore
import WebKit

/// Live runtime state for one Browser profile (isolated tabs, groups, split view, bookmarks,
/// history, WebExtensions, content blocker, and Keychain AutoFill scope).
@MainActor
@Observable
final class BrowserProfileRuntime: Identifiable {
    let id: UUID
    var name: String
    var icon: String
    var color: BrowserProfileColor
    let dataStoreID: UUID

    var tabs: [BrowserTabSession] = []
    var activeTabId: UUID?
    var splitTabId: UUID?
    var focusedPane: BrowserStore.SplitPane = .primary
    var splitRatio: Double = 0.5
    var tabGroups: [BrowserTabGroup] = []
    var bookmarks: [BrowserBookmark] = []
    var history: [BrowserHistoryEntry] = []
    var adBlockDisabledHosts: [String] = []
    var siteZooms: [String: Double] = [:]
    var autofillNeverSaveHosts: [String] = []
    var httpsOnlyExceptions: [String] = []
    var lockdownEnabledHosts: [String] = []
    var lockdownDisabledHosts: [String] = []
    var javascriptDisabledHosts: [String] = []
    var sitePermissions: [String: [String: BrowserPermissionSetting]] = [:]
    var proxyConfig: BrowserProxyConfig = .none
    var spaceId: String?
    var highlights: [BrowserWebHighlight] = []
    var darkModeSiteOverrides: [String: BrowserDarkModeSiteOverride] = [:]

    let extensionHost: BrowserExtensionHost
    let autofill: BrowserAutofillManager

    @ObservationIgnored var closedTabs: [BrowserTabRecord] = []

    init(
        profile: BrowserProfile,
        dataDirectory: URL,
        credentialStore: any BrowserCredentialStore
    ) {
        self.id = profile.id
        self.name = profile.name
        self.icon = profile.icon
        self.color = profile.color
        self.dataStoreID = profile.dataStoreID
        self.splitRatio = profile.splitRatio
        self.tabGroups = profile.tabGroups
        self.bookmarks = profile.bookmarks
        self.history = profile.history
        self.adBlockDisabledHosts = profile.adBlockDisabledHosts
        self.siteZooms = profile.siteZooms
        self.autofillNeverSaveHosts = profile.autofillNeverSaveHosts
        self.httpsOnlyExceptions = profile.httpsOnlyExceptions
        self.lockdownEnabledHosts = profile.lockdownEnabledHosts
        self.lockdownDisabledHosts = profile.lockdownDisabledHosts
        self.javascriptDisabledHosts = profile.javascriptDisabledHosts
        self.sitePermissions = profile.sitePermissions
        self.proxyConfig = profile.proxyConfig
        self.spaceId = profile.spaceId
        self.highlights = profile.highlights
        self.darkModeSiteOverrides = profile.darkModeSiteOverrides
        BrowserWebViewFactory.applyProxy(profile.proxyConfig, toProfileID: profile.dataStoreID)
        self.extensionHost = BrowserExtensionHost(
            profileID: profile.id,
            dataStoreID: profile.dataStoreID,
            dataDirectory: dataDirectory,
            initialRecords: profile.extensions
        )
        self.autofill = BrowserAutofillManager(profileID: profile.id, store: credentialStore)
    }

    func persistedProfile() -> BrowserProfile {
        BrowserProfile(
            id: id,
            name: name,
            icon: icon,
            color: color,
            dataStoreID: dataStoreID,
            tabs: tabs.map(\.record),
            activeTabId: activeTabId,
            splitTabId: splitTabId,
            splitRatio: splitRatio,
            tabGroups: tabGroups,
            bookmarks: bookmarks,
            history: history,
            adBlockDisabledHosts: adBlockDisabledHosts,
            siteZooms: siteZooms,
            extensions: extensionHost.records,
            autofillNeverSaveHosts: autofillNeverSaveHosts,
            httpsOnlyExceptions: httpsOnlyExceptions,
            lockdownEnabledHosts: lockdownEnabledHosts,
            lockdownDisabledHosts: lockdownDisabledHosts,
            javascriptDisabledHosts: javascriptDisabledHosts,
            sitePermissions: sitePermissions,
            proxyConfig: proxyConfig,
            spaceId: spaceId,
            highlights: highlights,
            darkModeSiteOverrides: darkModeSiteOverrides
        )
    }
}

/// App-wide state for Vesper's internal Browser (`AppModel.browser`).
///
/// Living on `AppModel` means open web tabs, profiles, split panes, logged-in sessions,
/// extensions, and active persona shares stay alive when switching between Chat, Knowledge,
/// Spaces, and Browser.
@MainActor
@Observable
final class BrowserStore {
    enum SplitPane: Equatable {
        case primary
        case secondary
    }

    private(set) var runtimes: [BrowserProfileRuntime] = []
    var activeProfileId: UUID = BrowserProfile.defaultProfileID

    var adBlockEnabled: Bool = true
    var adBlockConfig: BrowserAdBlockConfig = .default
    var securityConfig: BrowserSecurityConfig = .default
    var layoutConfig: BrowserLayoutConfig = .default
    var darkModeConfig: BrowserDarkModeConfig = .default
    var isFocusMode: Bool = false
    var openExternalLinksInBrowser: Bool = true
    var searchEngine: BrowserSearchEngine = .duckDuckGo
    var autofillEnabled: Bool = true

    /// Shared Wipr/uBO-style multi-list content blocker & Phase B scriptlet engine.
    let adBlockEngine: BrowserAdBlockEngine

    /// Server-side browser sharing config (personas, recent chats, never_share lists).
    var extensionConfig: BrowserExtensionConfig = BrowserExtensionConfig()
    var isRefreshingConfig = false

    /// Cached Knowledge pages for instant omnibox backlink matching.
    var knowledgePages: [KnowledgePageRow] = []
    var isRefreshingKnowledge = false
    @ObservationIgnored var lastKnowledgeRefreshAt: Date?

    /// Companion "Auto-Follow Active Tab" & Multi-Tab sharing state.
    var followShare: BrowserShare?
    var followPausedReason: String?
    var multiTabShare: BrowserShare?
    var multiTabShareCount: Int = 0
    var multiTabShareTabIDs: Set<UUID> = []
    @ObservationIgnored var autoFollowTask: Task<Void, Never>?

    /// UI triggers incremented by menu shortcuts so SwiftUI opens/focuses the matching control.
    var focusAddressBarTick: Int = 0
    var openAutofillPopoverTick: Int = 0
    var openExtensionsPopoverTick: Int = 0
    var openKnowledgePopoverTick: Int = 0
    var regionCaptureTabId: UUID?

    @ObservationIgnored weak var app: AppModel?
    @ObservationIgnored private let dataDirectory: URL
    @ObservationIgnored private let storageURL: URL
    @ObservationIgnored private let credentialStore: any BrowserCredentialStore
    @ObservationIgnored private var saveTask: Task<Void, Never>?
    @ObservationIgnored var sharePollTask: Task<Void, Never>?
    @ObservationIgnored var coPilotPollTask: Task<Void, Never>?
    @ObservationIgnored var inFlightCoPilotCommandIds: Set<String> = []
    @ObservationIgnored var inFlightCoPilotTabIds: Set<UUID> = []
    @ObservationIgnored private var didLoadInitialState = false

    // MARK: Active Profile Convenience Accessors

    var currentRuntime: BrowserProfileRuntime {
        if let match = runtimes.first(where: { $0.id == activeProfileId }) {
            return match
        }
        return runtimes[0]
    }

    var profiles: [BrowserProfileRuntime] { runtimes }
    var tabs: [BrowserTabSession] { currentRuntime.tabs }
    var activeTabId: UUID? {
        get { currentRuntime.activeTabId }
        set { currentRuntime.activeTabId = newValue }
    }
    var splitTabId: UUID? {
        get { currentRuntime.splitTabId }
        set { currentRuntime.splitTabId = newValue }
    }
    var focusedPane: SplitPane {
        get { currentRuntime.focusedPane }
        set { currentRuntime.focusedPane = newValue }
    }
    var splitRatio: Double {
        get { currentRuntime.splitRatio }
        set { currentRuntime.splitRatio = min(0.8, max(0.2, newValue)) }
    }
    var tabGroups: [BrowserTabGroup] { currentRuntime.tabGroups }
    var bookmarks: [BrowserBookmark] { currentRuntime.bookmarks }
    var history: [BrowserHistoryEntry] { currentRuntime.history }
    var adBlockDisabledHosts: [String] { currentRuntime.adBlockDisabledHosts }
    var siteZooms: [String: Double] { currentRuntime.siteZooms }
    var extensionHost: BrowserExtensionHost { currentRuntime.extensionHost }
    var autofill: BrowserAutofillManager { currentRuntime.autofill }

    /// Ordered tabs matching the sidebar display: pinned first, then grouped tabs, then ungrouped tabs.
    var orderedTabs: [BrowserTabSession] {
        BrowserTabGroupLogic.displayOrder(
            tabs: currentRuntime.tabs,
            groups: currentRuntime.tabGroups,
            isPinned: \.isPinned,
            groupId: \.groupId
        )
    }

    var pinnedTabs: [BrowserTabSession] { currentRuntime.tabs.filter(\.isPinned) }
    var regularTabs: [BrowserTabSession] { currentRuntime.tabs.filter { !$0.isPinned } }

    /// Primary (left) tab in the active profile.
    var primaryTab: BrowserTabSession? {
        if let activeId = currentRuntime.activeTabId,
           let match = currentRuntime.tabs.first(where: { $0.id == activeId })
        {
            return match
        }
        return orderedTabs.first
    }

    /// Secondary (right) tab when Split View is active.
    var splitTab: BrowserTabSession? {
        guard let splitId = currentRuntime.splitTabId,
              splitId != primaryTab?.id,
              let match = currentRuntime.tabs.first(where: { $0.id == splitId })
        else { return nil }
        return match
    }

    var isSplitViewActive: Bool { app?.keyController?.isSplitActive == true }

    /// The tab currently targeted by the omnibox, keyboard shortcuts, Find, Reader Mode, and Share.
    var activeTab: BrowserTabSession? {
        primaryTab
    }

    var canReopenClosedTab: Bool { !currentRuntime.closedTabs.isEmpty }

    var anyActiveShare: Bool {
        followShare != nil
            || multiTabShare != nil
            || runtimes.contains { runtime in runtime.tabs.contains(where: { $0.activeShare != nil }) }
    }

    var anyActiveCoPilot: Bool {
        runtimes.contains { runtime in
            runtime.tabs.contains(where: { $0.coPilotState?.enabled == true })
        }
    }

    var highlights: [BrowserWebHighlight] { currentRuntime.highlights }

    var isAutoFollowEnabled: Bool { layoutConfig.autoFollowCompanionTab }

    init(
        app: AppModel,
        dataDirectory: URL,
        credentialStore: any BrowserCredentialStore = KeychainBrowserCredentialStore(),
        adBlockFetcher: BrowserFilterListFetcher? = nil
    ) {
        self.app = app
        self.dataDirectory = dataDirectory
        self.storageURL = BrowserStorage.fileURL(dataDirectory: dataDirectory)
        self.credentialStore = credentialStore
        self.adBlockEngine = BrowserAdBlockEngine(dataDirectory: dataDirectory, fetcher: adBlockFetcher)
        loadPersistedState()
    }

    // MARK: Persistence

    private func loadPersistedState() {
        guard !didLoadInitialState else { return }
        didLoadInitialState = true
        let persisted = BrowserStorage.load(from: storageURL)
        adBlockEnabled = persisted.adBlockEnabled
        adBlockConfig = persisted.adBlockConfig
        securityConfig = persisted.securityConfig
        layoutConfig = persisted.layoutConfig
        darkModeConfig = persisted.darkModeConfig
        openExternalLinksInBrowser = persisted.openExternalLinksInBrowser
        searchEngine = persisted.searchEngine
        autofillEnabled = persisted.autofillEnabled

        let sourceProfiles = persisted.profiles.isEmpty ? [BrowserProfile.defaultPersonal()] : persisted.profiles
        runtimes = sourceProfiles.map { buildRuntime(from: $0) }
        if let activeID = persisted.activeProfileId, runtimes.contains(where: { $0.id == activeID }) {
            activeProfileId = activeID
        } else {
            activeProfileId = runtimes[0].id
        }

        Task {
            await recompileAdBlockAndApply()
            if adBlockEnabled && adBlockEngine.needsAutoUpdate(config: adBlockConfig) {
                await refreshAdBlockLists(silent: true)
            }
        }
        for runtime in runtimes {
            Task {
                await runtime.extensionHost.loadAllEnabledExtensions()
            }
        }
    }

    private func buildRuntime(from profile: BrowserProfile) -> BrowserProfileRuntime {
        let runtime = BrowserProfileRuntime(
            profile: profile,
            dataDirectory: dataDirectory,
            credentialStore: credentialStore
        )
        wireExtensionHost(runtime.extensionHost, for: runtime)

        if profile.tabs.isEmpty {
            let initial = createSession(record: BrowserTabRecord(), in: runtime)
            runtime.tabs = [initial]
            runtime.activeTabId = initial.id
            runtime.extensionHost.notifyTabOpened(initial)
        } else {
            runtime.tabs = profile.tabs.map { createSession(record: $0, in: runtime) }
            runtime.activeTabId = profile.activeTabId ?? runtime.tabs.first?.id
            if let splitID = profile.splitTabId,
               splitID != runtime.activeTabId,
               runtime.tabs.contains(where: { $0.id == splitID })
            {
                runtime.splitTabId = splitID
            }
            for tab in runtime.tabs {
                runtime.extensionHost.notifyTabOpened(tab)
            }
        }
        return runtime
    }

    private func wireExtensionHost(_ host: BrowserExtensionHost, for runtime: BrowserProfileRuntime) {
        host.tabsProvider = { [weak runtime] in runtime?.tabs ?? [] }
        host.activeTabProvider = { [weak self, weak runtime] in
            guard let self, let runtime else { return nil }
            // While `loadPersistedState` builds runtimes, `runtimes` is still empty, so
            // `activeTab` (via `currentRuntime`) must not be used until this runtime is registered.
            if runtime.id == self.activeProfileId, self.runtimes.contains(where: { $0 === runtime }) {
                return self.activeTab
            }
            return runtime.tabs.first(where: { $0.id == runtime.activeTabId }) ?? runtime.tabs.first
        }
        host.hostWindowProvider = { [weak self] in self?.app?.keyController?.window }
        host.onOpenTab = { [weak self, weak runtime] url, isPrivate, activate in
            guard let self, let runtime else { return nil }
            return self.newTab(url: url, isPrivate: isPrivate, select: activate, in: runtime)
        }
        host.onActivateTab = { [weak self, weak runtime] tabId in
            guard let self, let runtime else { return }
            if runtime.id != self.activeProfileId {
                self.switchProfile(to: runtime.id)
            }
            self.selectTab(tabId)
        }
        host.onCloseTab = { [weak self, weak runtime] tabId in
            guard let self, let runtime else { return }
            self.closeTab(tabId, in: runtime)
        }
        host.onDuplicateTab = { [weak self, weak runtime] tabId, activate in
            guard let self, let runtime,
                  let source = runtime.tabs.first(where: { $0.id == tabId })
            else { return nil }
            return self.newTab(url: URL(string: source.urlString), isPrivate: source.isPrivate, select: activate, in: runtime)
        }
        host.onSetPinned = { [weak self, weak runtime] tabId, pinned in
            guard let self, let runtime,
                  let tab = runtime.tabs.first(where: { $0.id == tabId })
            else { return }
            tab.isPinned = pinned
            runtime.extensionHost.notifyTabChanged([.pinned], for: tab)
            self.scheduleSave()
        }
        host.onRecordsChanged = { [weak self] _ in
            self?.scheduleSave()
        }
    }

    func scheduleSave() {
        saveTask?.cancel()
        saveTask = Task { @MainActor [weak self] in
            try? await Task.sleep(for: .milliseconds(450))
            guard !Task.isCancelled else { return }
            self?.saveNow()
        }
    }

    func saveNow() {
        saveTask?.cancel()
        saveTask = nil
        let persistedProfiles = runtimes.map { $0.persistedProfile() }
        let active = currentRuntime
        let snapshot = BrowserPersistedState(
            tabs: active.tabs.map(\.record),
            activeTabId: active.activeTabId,
            bookmarks: active.bookmarks,
            history: active.history,
            adBlockEnabled: adBlockEnabled,
            adBlockDisabledHosts: active.adBlockDisabledHosts,
            openExternalLinksInBrowser: openExternalLinksInBrowser,
            searchEngine: searchEngine,
            siteZooms: active.siteZooms,
            profiles: persistedProfiles,
            activeProfileId: activeProfileId,
            autofillEnabled: autofillEnabled,
            adBlockConfig: adBlockConfig,
            securityConfig: securityConfig,
            layoutConfig: layoutConfig,
            darkModeConfig: darkModeConfig
        )
        do {
            try BrowserStorage.save(snapshot, to: storageURL)
        } catch {
            vlog("browser state save failed: \(error)")
        }
    }

    // MARK: Profiles

    func switchProfile(to id: UUID) {
        guard runtimes.contains(where: { $0.id == id }), activeProfileId != id else { return }
        regionCaptureTabId = nil
        activeProfileId = id
        currentRuntime.autofill.reload()
        currentRuntime.extensionHost.rebuildToolbarItems()
        scheduleSave()
        scheduleAutoFollowSync()
        showToast("Switched to \(currentRuntime.name) profile", tone: .neutral)
    }

    @discardableResult
    func createProfile(name: String, icon: String, color: BrowserProfileColor) -> BrowserProfileRuntime {
        let existing = runtimes.map { $0.persistedProfile() }
        let profile = BrowserProfileLogic.makeProfile(name: name, icon: icon, color: color, existing: existing)
        let runtime = buildRuntime(from: profile)
        runtimes.append(runtime)
        activeProfileId = runtime.id
        Task {
            applyAdBlockToTabs(in: runtime)
            await runtime.extensionHost.loadAllEnabledExtensions()
        }
        scheduleSave()
        showToast("Created \(runtime.name) profile", tone: .success)
        return runtime
    }

    func updateProfile(id: UUID, name: String, icon: String, color: BrowserProfileColor) {
        guard let runtime = runtimes.first(where: { $0.id == id }) else { return }
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmed.isEmpty { runtime.name = trimmed }
        if !icon.isEmpty { runtime.icon = icon }
        runtime.color = color
        scheduleSave()
    }

    func deleteProfile(id: UUID) {
        guard runtimes.count > 1, let idx = runtimes.firstIndex(where: { $0.id == id }) else { return }
        let removed = runtimes.remove(at: idx)
        for tab in removed.tabs {
            if tab.activeShare != nil {
                Task { await stopShare(for: tab, reason: "profile_deleted") }
            }
            tab.teardown()
        }
        removed.extensionHost.teardown()
        if activeProfileId == id {
            activeProfileId = runtimes[0].id
        }
        scheduleSave()
        showToast("Deleted \(removed.name) profile", tone: .neutral)
    }


    func showToast(
        _ title: String,
        tone: ToastTone,
        actionLabel: String? = nil,
        onEvent: @escaping @MainActor (ToastEventKind) -> Void = { _ in }
    ) {
        let toast = ToastItemModel(
            id: "browser.\(UUID().uuidString.prefix(8))",
            title: title,
            tone: tone,
            actionLabel: actionLabel
        )
        app?.keyController?.showNativeToast(toast, onEvent: onEvent)
    }
}
