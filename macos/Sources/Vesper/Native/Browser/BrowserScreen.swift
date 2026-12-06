import AppKit
import SwiftUI
import VesperCore

/// Tracks mounted `BrowserScreen` panes per `ShellState` so Focus Mode restores
/// `sidebarHidden` / `railHidden` when the last Browser pane disappears without
/// clobbering another split Browser pane in the same tab.
@MainActor
final class BrowserFocusModeShellTracker {
    static let shared = BrowserFocusModeShellTracker()

    private struct Entry {
        var paneIds: Set<UUID> = []
        var hidShellChrome = false
    }

    private var entries: [ObjectIdentifier: Entry] = [:]

    func register(paneId: UUID, state: ShellState, focusMode: Bool) {
        let key = ObjectIdentifier(state)
        var entry = entries[key] ?? Entry()
        entry.paneIds.insert(paneId)
        entries[key] = entry
        sync(state: state, focusMode: focusMode)
    }

    func sync(state: ShellState, focusMode: Bool) {
        let key = ObjectIdentifier(state)
        var entry = entries[key] ?? Entry()
        if focusMode {
            state.sidebarHidden = true
            state.railHidden = true
            entry.hidShellChrome = true
        } else if entry.hidShellChrome || state.sidebarHidden || state.railHidden {
            state.sidebarHidden = false
            state.railHidden = false
            entry.hidShellChrome = false
        }
        entries[key] = entry
    }

    func unregister(paneId: UUID, state: ShellState) {
        let key = ObjectIdentifier(state)
        guard var entry = entries[key] else { return }
        entry.paneIds.remove(paneId)
        if entry.paneIds.isEmpty {
            if entry.hidShellChrome {
                state.sidebarHidden = false
                state.railHidden = false
            }
            entries.removeValue(forKey: key)
        } else {
            entries[key] = entry
        }
    }
}

/// Native internal Browser screen: slim single-row omnibox + WebExtensions + Keychain AutoFill +
/// Split View + Downloads + Vesper integration controls above isolated `WKWebView` panes.
struct BrowserScreen: View {
    @Environment(NativeScreenContext.self) var context
    @Environment(\.vesperTheme) var theme
    @Environment(\.colorScheme) var colorScheme

    @State var omniboxText = ""
    @State var isEditingOmnibox = false
    @State var selectedSuggestionIndex: Int?
    @FocusState var omniboxFocused: Bool

    @State var sharePopoverOpen = false
    @State var coPilotPopoverOpen = false
    @State var shieldPopoverOpen = false
    @State var siteSecurityPopoverOpen = false
    @State var autofillPopoverOpen = false
    @State var extensionsPopoverOpen = false
    @State var downloadsPopoverOpen = false
    @State var knowledgePopoverOpen = false
    @State var darkModePopoverOpen = false
    @State private var omniboxPeekVisible = false
    @State private var sidebarPeekVisible = false
    @State private var focusPaneId = UUID()

    private var anyPopoverOpen: Bool {
        sharePopoverOpen || coPilotPopoverOpen || shieldPopoverOpen || siteSecurityPopoverOpen || autofillPopoverOpen || extensionsPopoverOpen || downloadsPopoverOpen || knowledgePopoverOpen || darkModePopoverOpen
    }

    @State var askPrompt = ""
    @State var shareUntil = "page"
    @State var shareIncludeScreenshot = true
    @State var selectedShareTarget = "companion"
    @State var selectedCoPilotTarget = "companion"
    @State var isSubmittingAction = false
    @State var highlightColor: BrowserHighlightColor = .yellow
    @State var highlightNote = ""
    @State var multiTabSelection: Set<UUID> = []
    @State var multiTabPickerExpanded = false

    static let savedLinksRequest = API.listLibraryItems(kind: .link, offset: 0)
    private static let spacesRequest = API.listChatSpaces()

    private var store: BrowserStore? {
        context.window()?.app.browser
    }

    var boundTabId: UUID? {
        context.match.query["tab"].flatMap(UUID.init(uuidString:))
    }

    static func resolveTab(
        boundTabId: UUID?,
        tabs: [BrowserTabSession],
        activeTab: BrowserTabSession?
    ) -> BrowserTabSession? {
        if let boundTabId, let bound = tabs.first(where: { $0.id == boundTabId }) {
            return bound
        }
        return activeTab
    }

    static func resolveTab(boundTabId: UUID?, in store: BrowserStore) -> BrowserTabSession? {
        resolveTab(boundTabId: boundTabId, tabs: store.tabs, activeTab: store.activeTab)
    }

    func effectiveTab(in store: BrowserStore) -> BrowserTabSession? {
        Self.resolveTab(boundTabId: boundTabId, in: store)
    }

    var body: some View {
        Group {
            if let store {
                browserContent(store: store)
            } else {
                ProgressView()
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .onAppear {
            attachToShell()
            handleIncomingQueryURL()
        }
        .onDisappear {
            context.find.searcher = nil
            if let state = context.window()?.state {
                BrowserFocusModeShellTracker.shared.unregister(paneId: focusPaneId, state: state)
            }
        }
        .onChange(of: context.match) { _, _ in
            handleIncomingQueryURL()
        }
    }

    @ViewBuilder
    private func browserContent(store: BrowserStore) -> some View {
        let activeTab = effectiveTab(in: store)
        let chromeAutoHidden = store.isFocusMode || store.layoutConfig.autoHideOmnibox
        let showOmnibox = !chromeAutoHidden || isEditingOmnibox || omniboxPeekVisible || anyPopoverOpen
        let canHoverPeekSidebar = store.layoutConfig.hoverPeekSidebar && (context.window()?.isSidebarCollapsed == true || store.isFocusMode)

        VStack(spacing: 0) {
            if showOmnibox {
                omniboxBar(store: store, tab: activeTab)
                    .onHover { hovering in
                        if chromeAutoHidden && !hovering && !isEditingOmnibox && !anyPopoverOpen {
                            omniboxPeekVisible = false
                        }
                    }
                if let tab = activeTab, tab.isLoading {
                    GeometryReader { geo in
                        Rectangle()
                            .fill(theme.palette.accent)
                            .frame(width: max(12, geo.size.width * min(1, max(0.05, tab.estimatedProgress))), height: 2)
                            .animation(.easeOut(duration: 0.15), value: tab.estimatedProgress)
                    }
                    .frame(height: 2)
                } else {
                    Divider().opacity(0.45)
                }
            }

            if let tab = activeTab, let pending = tab.pendingCredentialSave {
                savePasswordBanner(store: store, tab: tab, pending: pending)
                Divider().opacity(0.4)
            }

            if let tab = activeTab, tab.passkeyFallbackSuggested {
                passkeyFallbackBanner(store: store, tab: tab)
                Divider().opacity(0.4)
            }

            if let tab = activeTab, let coPilot = tab.coPilotState, coPilot.enabled {
                BrowserCoPilotBanner(
                    state: coPilot,
                    statusText: tab.coPilotStatusText,
                    onTakeOver: {
                        Task { await store.takeOverCoPilot(for: tab, resume: false) }
                    },
                    onResume: {
                        Task { await store.takeOverCoPilot(for: tab, resume: true) }
                    },
                    onOpenChat: {
                        context.window()?.openCompanionChat(coPilot.chatId)
                    },
                    onStop: {
                        Task { await store.disableCoPilot(for: tab, reason: "person") }
                    }
                )
            }

            if let tab = activeTab, let gate = tab.pendingCoPilotGate, gate.status == "awaiting_approval" {
                BrowserCoPilotActionGateBar(
                    command: gate,
                    onApprove: {
                        Task { await store.decideCoPilotGate(gate, approved: true, for: tab) }
                    },
                    onDeny: {
                        Task { await store.decideCoPilotGate(gate, approved: false, for: tab) }
                    },
                    onTakeOver: {
                        Task { await store.takeOverCoPilot(for: tab, resume: false) }
                    }
                )
            }

            ZStack(alignment: .topLeading) {
                if let tab = activeTab {
                    browserPane(store: store, tab: tab)
                } else {
                    Color.clear
                }

                // Top-edge hover sensor to peek the hidden omnibox in Auto-Hide / Focus Mode.
                if chromeAutoHidden && !showOmnibox {
                    Color.clear
                        .frame(maxWidth: .infinity)
                        .frame(height: 6)
                        .contentShape(Rectangle())
                        .onHover { hovering in
                            if hovering {
                                withAnimation(.easeOut(duration: 0.14)) {
                                    omniboxPeekVisible = true
                                }
                            }
                        }
                }

                // Arc-style left-edge hover-peek sidebar when the native sidebar is collapsed.
                if canHoverPeekSidebar && !sidebarPeekVisible {
                    Color.clear
                        .frame(width: 6)
                        .frame(maxHeight: .infinity)
                        .contentShape(Rectangle())
                        .onHover { hovering in
                            if hovering {
                                withAnimation(.easeOut(duration: 0.15)) {
                                    sidebarPeekVisible = true
                                }
                            }
                        }
                }

                if canHoverPeekSidebar && sidebarPeekVisible {
                    HStack(spacing: 0) {
                        BrowserSidebarView(store: store, context: context)
                            .frame(width: 215)
                            .frame(maxHeight: .infinity)
                            .background(theme.palette.surface)
                            .overlay(alignment: .trailing) {
                                Rectangle()
                                    .fill(theme.palette.border.opacity(0.65))
                                    .frame(width: 1)
                            }
                            .shadow(color: .black.opacity(0.28), radius: 14, x: 4, y: 0)
                            .onHover { hovering in
                                if !hovering {
                                    withAnimation(.easeOut(duration: 0.15)) {
                                        sidebarPeekVisible = false
                                    }
                                }
                            }
                        Spacer(minLength: 0)
                    }
                    .transition(.move(edge: .leading).combined(with: .opacity))
                }

                if isEditingOmnibox {
                    omniboxSuggestionsOverlay(store: store)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .onChange(of: store.isFocusMode) { _, focus in
            syncFocusModeToShell(focus)
            if !focus {
                omniboxPeekVisible = false
                sidebarPeekVisible = false
            }
        }
        .onChange(of: store.activeProfileId) { _, _ in
            syncActiveTabChrome(store: store)
        }
        .onChange(of: activeTab?.id) { _, _ in
            syncActiveTabChrome(store: store)
        }
        .onChange(of: activeTab?.urlString) { _, _ in
            syncActiveTabChrome(store: store)
        }
        .onChange(of: activeTab?.title) { _, _ in
            syncActiveTabChrome(store: store)
        }
        .onChange(of: store.focusAddressBarTick) { _, _ in
            focusOmnibox(store: store)
        }
        .onChange(of: store.openAutofillPopoverTick) { _, _ in
            autofillPopoverOpen = true
        }
        .onChange(of: store.openExtensionsPopoverTick) { _, _ in
            extensionsPopoverOpen = true
        }
        .onChange(of: store.openKnowledgePopoverTick) { _, _ in
            knowledgePopoverOpen = true
            Task { await store.refreshKnowledgeIndex(force: true) }
        }
        .onChange(of: omniboxFocused) { _, focused in
            isEditingOmnibox = focused
            selectedSuggestionIndex = nil
            if focused {
                omniboxText = effectiveTab(in: store)?.urlString ?? ""
            } else {
                syncOmniboxDisplay(store: store)
            }
        }
        .onChange(of: omniboxText) { _, _ in
            selectedSuggestionIndex = nil
        }
        .task {
            syncActiveTabChrome(store: store)
            context.store.load(Self.savedLinksRequest)
            context.store.load(Self.spacesRequest)
            await store.refreshExtensionConfig()
            await store.refreshKnowledgeIndex()
            store.scheduleAutoFollowSync()
        }
    }

    // MARK: Browser Pane Canvas

    private func browserPane(
        store: BrowserStore,
        tab: BrowserTabSession
    ) -> some View {
        ZStack {
            if tab.hasLoadedPage {
                BrowserWebViewContainer(webView: tab.webView)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .overlay {
                        if let fallbackURL = tab.pendingHTTPSFallbackURL {
                            httpsFallbackOverlay(fallbackURL: fallbackURL, store: store, tab: tab)
                        } else if let tlsError = tab.tlsErrorMessage {
                            tlsErrorOverlay(error: tlsError, tab: tab)
                        } else if let error = tab.loadError {
                            loadErrorOverlay(error: error, tab: tab)
                        }
                    }
                    .overlay {
                        if store.regionCaptureTabId == tab.id {
                            BrowserRegionCaptureOverlay(
                                onCapture: { rect, destination in
                                    Task { await store.completeRegionCapture(tab: tab, rect: rect, destination: destination) }
                                },
                                onCancel: { store.cancelRegionCapture() }
                            )
                        }
                    }
            } else {
                newTabStartPage(store: store, tab: tab)
            }
        }
        .overlay {
            if let coPilot = tab.coPilotState, coPilot.enabled, !coPilot.paused {
                Rectangle()
                    .strokeBorder(theme.palette.accent.opacity(0.65), lineWidth: 2)
                    .shadow(color: theme.palette.accent.opacity(0.35), radius: 6)
                    .allowsHitTesting(false)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    // MARK: Save Password Banner

    private func savePasswordBanner(
        store: BrowserStore,
        tab: BrowserTabSession,
        pending: BrowserPendingCredentialSave
    ) -> some View {
        HStack(spacing: 10) {
            Image(systemName: "key.fill")
                .font(.system(size: 12))
                .foregroundStyle(theme.palette.accent)
            Text(
                pending.isUpdate
                    ? "Update saved Keychain password for **\(pending.username)** on **\(pending.host)**?"
                    : "Save password for **\(pending.username)** on **\(pending.host)** in macOS Keychain?"
            )
            .font(.system(size: 11.5))
            .lineLimit(1)
            Spacer(minLength: 6)
            Button("Never") {
                store.neverSavePasswords(for: pending.host, tab: tab)
            }
            .controlSize(.small)
            Button("Not Now") {
                store.dismissPendingCredential(for: tab)
            }
            .controlSize(.small)
            Button(pending.isUpdate ? "Update" : "Save") {
                store.savePendingCredential(for: tab)
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.small)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
        .background(theme.palette.surface)
    }

    private func passkeyFallbackBanner(store: BrowserStore, tab: BrowserTabSession) -> some View {
        HStack(spacing: 10) {
            Image(systemName: "person.badge.key.fill")
                .font(.system(size: 12))
                .foregroundStyle(.orange)
            Text("This site requested a **Passkey**, which requires Safari on macOS.")
                .font(.system(size: 11.5))
                .lineLimit(1)
            Spacer(minLength: 6)
            Button("Dismiss") {
                tab.passkeyFallbackSuggested = false
            }
            .controlSize(.small)
            Button("Open in Safari") {
                tab.passkeyFallbackSuggested = false
                if let url = URL(string: tab.urlString) {
                    NSWorkspace.shared.open(url)
                }
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.small)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
        .background(Color.orange.opacity(0.08))
    }

    private func httpsFallbackOverlay(fallbackURL: URL, store: BrowserStore, tab: BrowserTabSession) -> some View {
        let host = fallbackURL.host ?? fallbackURL.absoluteString
        return VStack(spacing: 12) {
            Image(systemName: "lock.trianglebadge.exclamationmark.fill")
                .font(.system(size: 32))
                .foregroundStyle(.orange)
            Text("Secure Connection Unavailable")
                .font(.system(size: 16, weight: .semibold))
            Text("HTTPS-Only Mode couldn't connect securely to **\(host)**. Continuing over plain HTTP exposes traffic on this network.")
                .font(.system(size: 12.5))
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .frame(maxWidth: 420)
            HStack(spacing: 10) {
                Button("Go Back") {
                    tab.pendingHTTPSFallbackURL = nil
                    if tab.canGoBack { tab.goBack() }
                }
                .buttonStyle(.borderedProminent)
                Button("Continue to HTTP for \(host)") {
                    store.allowHTTPFallback(for: tab)
                }
            }
        }
        .padding(28)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(theme.palette.background)
    }

    private func tlsErrorOverlay(error: String, tab: BrowserTabSession) -> some View {
        VStack(spacing: 12) {
            Image(systemName: "exclamationmark.shield.fill")
                .font(.system(size: 34))
                .foregroundStyle(.red)
            Text("Connection Is Not Private")
                .font(.system(size: 16, weight: .semibold))
            Text("WebKit rejected the TLS certificate for **\(tab.displayHost.isEmpty ? "this site" : tab.displayHost)**.")
                .font(.system(size: 12.5))
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .frame(maxWidth: 420)
            Text(error)
                .font(.system(size: 11.5).monospaced())
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .frame(maxWidth: 440)
            HStack(spacing: 10) {
                Button("Go Back") {
                    tab.tlsErrorMessage = nil
                    if tab.canGoBack { tab.goBack() }
                }
                .buttonStyle(.borderedProminent)
                Button("Reload") {
                    tab.reload()
                }
            }
        }
        .padding(28)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(theme.palette.background)
    }

    // MARK: Shell Sync

    private func attachToShell() {
        guard let store else { return }
        context.sidebarView = AnyView(BrowserSidebarView(store: store, context: context))
        if let state = context.window()?.state {
            BrowserFocusModeShellTracker.shared.register(paneId: focusPaneId, state: state, focusMode: store.isFocusMode)
        }
        syncActiveTabChrome(store: store)
    }

    private func syncFocusModeToShell(_ focus: Bool) {
        guard let state = context.window()?.state else { return }
        BrowserFocusModeShellTracker.shared.sync(state: state, focusMode: focus)
    }

    private func handleIncomingQueryURL() {
        guard let store, let raw = context.match.query["url"], let url = URL(string: raw), BrowserURLResolver.isWebURL(url) else {
            return
        }
        let inNewTab = context.match.query["newTab"] != "0"
        store.openURL(url, inNewTab: inNewTab, reuseExisting: true)
        context.navigate("/browser", replace: true)
    }

    private func syncActiveTabChrome(store: BrowserStore) {
        let tab = effectiveTab(in: store)
        context.find.searcher = tab?.webView
        context.chrome = NativeChrome(
            title: tab?.displayTitle ?? "Browser",
            subtitle: tab?.displayHost.isEmpty == false ? tab?.displayHost : store.currentRuntime.name,
            toolbarItems: [],
            inspector: nil
        )
        if !omniboxFocused {
            syncOmniboxDisplay(store: store)
        }
    }

    func syncOmniboxDisplay(store: BrowserStore) {
        guard let tab = effectiveTab(in: store), tab.hasLoadedPage else {
            omniboxText = ""
            return
        }
        let idn = tab.hostSecurityDisplay
        if idn.isSuspiciousIDN, !idn.displayHost.isEmpty {
            omniboxText = idn.displayHost
        } else {
            omniboxText = BrowserURLResolver.displayAddress(for: tab.urlString)
        }
    }

    private func focusOmnibox(store: BrowserStore) {
        omniboxPeekVisible = true
        omniboxText = effectiveTab(in: store)?.urlString ?? ""
        context.window()?.window?.makeFirstResponder(nil)
        omniboxFocused = true
    }
}
