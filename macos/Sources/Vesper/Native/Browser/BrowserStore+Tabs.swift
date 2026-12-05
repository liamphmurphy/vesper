import AppKit
import Foundation
import VesperCore

extension BrowserStore {
    // MARK: Tab Lifecycle

    func createSession(record: BrowserTabRecord, in runtime: BrowserProfileRuntime) -> BrowserTabSession {
        let session = BrowserTabSession(
            record: record,
            profileID: runtime.id,
            profileDataStoreID: runtime.dataStoreID,
            contentRuleLists: adBlockEngine.compiledRuleLists,
            adBlockPageScript: adBlockEngine.compiledPageScript,
            adBlockActive: isAdBlockActive(for: record.url, in: runtime),
            darkModeState: effectiveDarkModeState(for: record.url, in: runtime),
            webExtensionController: runtime.extensionHost.controller,
            lockdownModeEnabled: isLockdownActive(for: record.url, in: runtime),
            proxyConfig: runtime.proxyConfig
        )
        session.adBlockActiveProvider = { [weak self, weak runtime] url in
            guard let self, let runtime else { return true }
            return self.isAdBlockActive(for: url, in: runtime)
        }
        session.darkModeStateProvider = { [weak self, weak runtime] url in
            guard let self, let runtime else { return .disabled }
            return self.effectiveDarkModeState(for: url, in: runtime)
        }
        session.securityConfigProvider = { [weak self] in
            self?.securityConfig ?? .default
        }
        session.httpsOnlyExceptionsProvider = { [weak runtime] in
            runtime?.httpsOnlyExceptions ?? []
        }
        session.lockdownActiveProvider = { [weak self, weak runtime] url in
            guard let self, let runtime else { return false }
            return self.isLockdownActive(for: url, in: runtime)
        }
        session.javascriptAllowedProvider = { [weak runtime] url in
            guard let runtime else { return true }
            return BrowserHTTPSGuard.isJavaScriptAllowed(for: url, disabledHosts: runtime.javascriptDisabledHosts)
        }
        session.sitePermissionProvider = { [weak runtime] host, kind in
            guard let runtime, let normalized = BrowserPageGuard.normalizeHost(host) else { return .ask }
            return runtime.sitePermissions[normalized]?[kind.rawValue] ?? .ask
        }
        session.onSitePermissionChanged = { [weak self, weak runtime] host, kind, setting in
            guard let self, let runtime else { return }
            self.setSitePermission(host: host, kind: kind, setting: setting, in: runtime)
        }
        session.highlightsProvider = { [weak self, weak runtime] url in
            guard let self, let runtime else { return [] }
            return self.highlights(for: url, in: runtime)
        }
        session.neverShareProvider = { [weak self] in self?.extensionConfig.neverShare ?? BrowserNeverShareLists() }
        session.hostZoomProvider = { [weak self, weak runtime] host in
            guard let self, let runtime else { return nil }
            let normalized = BrowserPageGuard.normalizeHost(host)
            return self.layoutConfig.effectiveZoom(for: normalized, siteZooms: runtime.siteZooms)
        }
        session.onOpenNewTab = { [weak self, weak runtime] url, isPrivate in
            guard let self, let runtime else { return }
            _ = self.newTab(url: url, isPrivate: isPrivate, select: true, in: runtime)
        }
        session.onPageCommitted = { [weak self] _ in
            self?.scheduleSave()
        }
        session.onPageFinished = { [weak self, weak runtime] tab in
            guard let self, let runtime else { return }
            if !tab.isPrivate, !tab.urlString.isEmpty {
                runtime.history = BrowserTabListLogic.recordVisit(
                    url: tab.urlString,
                    title: tab.displayTitle,
                    in: runtime.history
                )
            }
            self.scheduleSave()
            if self.activeTab?.id == tab.id {
                self.scheduleAutoFollowSync()
            }
        }
        session.onStateChanged = { [weak self] in
            self?.scheduleSave()
        }
        session.onTabShouldClose = { [weak self, weak runtime] tab in
            guard let self, let runtime else { return }
            self.closeTab(tab.id, in: runtime)
        }
        session.onSnapshotDue = { [weak self] tab in
            guard let self else { return }
            Task { await self.sendSnapshot(for: tab) }
        }
        session.onStopShare = { [weak self] tab, reason in
            guard let self else { return }
            Task { await self.stopShare(for: tab, reason: reason) }
        }
        session.onRevokeCoPilot = { [weak self] tab, reason in
            guard let self else { return }
            Task { await self.disableCoPilot(for: tab, reason: reason) }
        }
        session.onCredentialsSubmitted = { [weak self, weak runtime] tab, url, username, password in
            guard let self, let runtime else { return }
            if let pending = runtime.autofill.evaluateSubmission(
                urlString: url,
                username: username,
                password: password,
                isPrivate: tab.isPrivate,
                autofillEnabled: self.autofillEnabled,
                neverSaveHosts: runtime.autofillNeverSaveHosts
            ) {
                tab.pendingCredentialSave = pending
            }
        }
        session.onExtensionPropertiesChanged = { [weak runtime] tab, props in
            runtime?.extensionHost.notifyTabChanged(props, for: tab)
        }
        session.webView.contextCallbacks = BrowserWKWebView.ContextCallbacks(
            onAskPersona: { [weak self, weak session] in
                guard let self, let session else { return }
                Task { await self.askPersonaFromContextMenu(tab: session) }
            },
            onHighlightToKnowledge: { [weak self, weak session] in
                guard let self, let session else { return }
                Task { await self.highlightSelection(in: session) }
            },
            onClipToKnowledge: { [weak self, weak session] in
                guard let self, let session else { return }
                Task { await self.clipToKnowledge(tab: session, includeSelectionOnlyIfPresent: true) }
            },
            onSaveLink: { [weak self, weak session] in
                guard let self, let session else { return }
                Task { await self.saveToReadingList(tab: session) }
            },
            onCopyMarkdownQuote: { [weak self, weak session] in
                guard let self, let session else { return }
                Task { await self.copyMarkdownQuote(tab: session) }
            },
            onScreenshotToNotes: { [weak self, weak session] in
                guard let self, let session else { return }
                Task { await self.screenshotToKnowledge(tab: session) }
            },
            onCaptureRegionScreenshot: { [weak self, weak session] in
                guard let self, let session else { return }
                self.beginRegionCapture(for: session)
            },
            onAutofillKeychain: { [weak self] in
                self?.triggerAutofillPopover()
            },
            onGeneratePassword: { [weak self, weak session] in
                guard let self, let session else { return }
                Task { await self.generateAndFillPassword(for: session) }
            },
            onOpenInSplitView: { [weak self, weak session] in
                guard let self, let session else { return }
                self.openInSplitView(tabId: session.id)
            },
            onOpenInSafari: { [weak session] in
                guard let session, let url = URL(string: session.urlString), BrowserURLResolver.isWebURL(url) else { return }
                NSWorkspace.shared.open(url)
            }
        )
        return session
    }

    @discardableResult
    func newTab(
        url: URL? = nil,
        isPrivate: Bool = false,
        select: Bool = true,
        groupId: UUID? = nil,
        in targetRuntime: BrowserProfileRuntime? = nil
    ) -> BrowserTabSession {
        let runtime = targetRuntime ?? currentRuntime
        let previous = runtime.tabs.first(where: { $0.id == runtime.activeTabId })
        let record = BrowserTabRecord(
            url: url?.absoluteString ?? "",
            title: isPrivate ? "Private Tab" : "New Tab",
            isPinned: false,
            isPrivate: isPrivate,
            groupId: isPrivate ? nil : groupId
        )
        let session = createSession(record: record, in: runtime)
        runtime.tabs.append(session)
        runtime.extensionHost.notifyTabOpened(session)
        if select {
            if runtime.focusedPane == .secondary, runtime.splitTabId != nil {
                runtime.splitTabId = session.id
            } else {
                runtime.activeTabId = session.id
                runtime.focusedPane = .primary
            }
            runtime.extensionHost.notifyTabActivated(session, previous: previous)
            if url == nil && runtime.id == activeProfileId {
                focusAddressBarTick &+= 1
            }
        }
        scheduleSave()
        return session
    }

    /// Opens a URL in the active empty tab (if any) or a new tab, optionally reusing an existing
    /// tab already showing the exact URL.
    func openURL(_ url: URL, inNewTab: Bool = true, isPrivate: Bool = false, reuseExisting: Bool = false) {
        guard BrowserURLResolver.isWebURL(url) else { return }
        let runtime = currentRuntime
        if reuseExisting, !isPrivate, let existing = runtime.tabs.first(where: { !$0.isPrivate && $0.urlString == url.absoluteString }) {
            selectTab(existing.id)
            return
        }
        if !inNewTab, let current = activeTab {
            current.load(url)
            return
        }
        if !isPrivate, let current = activeTab, !current.isPrivate, !current.hasLoadedPage {
            current.load(url)
            return
        }
        _ = newTab(url: url, isPrivate: isPrivate, select: true, in: runtime)
    }

    func navigateActiveTab(input: String) {
        guard let url = BrowserURLResolver.resolve(input, searchEngine: searchEngine) else { return }
        if let active = activeTab {
            active.load(url)
        } else {
            _ = newTab(url: url, select: true)
        }
    }

    func selectTab(_ id: UUID) {
        let runtime = currentRuntime
        guard let next = runtime.tabs.first(where: { $0.id == id }) else { return }
        let previous = activeTab
        if runtime.splitTabId == id {
            runtime.focusedPane = .secondary
        } else {
            runtime.activeTabId = id
            runtime.focusedPane = .primary
        }
        if previous?.id != next.id {
            runtime.extensionHost.notifyTabActivated(next, previous: previous)
            scheduleAutoFollowSync()
        }
        scheduleSave()
    }

    func selectNumberedTab(_ number: Int) {
        let ordered = orderedTabs
        guard let idx = BrowserTabListLogic.indexForNumberedShortcut(number, count: ordered.count) else { return }
        selectTab(ordered[idx].id)
    }

    func selectNextTab() {
        let ordered = orderedTabs
        let currentIdx = activeTab.flatMap { tab in ordered.firstIndex(where: { $0.id == tab.id }) }
        guard let next = BrowserTabListLogic.nextIndex(after: currentIdx, count: ordered.count) else { return }
        selectTab(ordered[next].id)
    }

    func selectPreviousTab() {
        let ordered = orderedTabs
        let currentIdx = activeTab.flatMap { tab in ordered.firstIndex(where: { $0.id == tab.id }) }
        guard let prev = BrowserTabListLogic.previousIndex(before: currentIdx, count: ordered.count) else { return }
        selectTab(ordered[prev].id)
    }

    func closeActiveTab() {
        guard let active = activeTab else { return }
        closeTab(active.id)
    }

    func closeTab(_ id: UUID, in targetRuntime: BrowserProfileRuntime? = nil) {
        let runtime = targetRuntime ?? currentRuntime
        let ordered = BrowserTabGroupLogic.displayOrder(
            tabs: runtime.tabs,
            groups: runtime.tabGroups,
            isPinned: \.isPinned,
            groupId: \.groupId
        )
        guard let rawIndex = runtime.tabs.firstIndex(where: { $0.id == id }) else { return }
        let removed = runtime.tabs.remove(at: rawIndex)
        if regionCaptureTabId == id { regionCaptureTabId = nil }
        if removed.coPilotState?.enabled == true {
            Task { await disableCoPilot(for: removed, reason: "tab_closed") }
        }
        if removed.activeShare != nil {
            Task { await stopShare(for: removed, reason: "tab_closed") }
        }
        if !removed.isPrivate, !removed.urlString.isEmpty {
            runtime.closedTabs.append(removed.record)
            if runtime.closedTabs.count > 20 { runtime.closedTabs.removeFirst(runtime.closedTabs.count - 20) }
        }
        runtime.extensionHost.notifyTabClosed(removed)
        removed.teardown()

        if runtime.tabs.isEmpty {
            let fresh = createSession(record: BrowserTabRecord(), in: runtime)
            runtime.tabs = [fresh]
            runtime.activeTabId = fresh.id
            runtime.splitTabId = nil
            runtime.focusedPane = .primary
            runtime.extensionHost.notifyTabOpened(fresh)
            if runtime.id == activeProfileId { focusAddressBarTick &+= 1 }
        } else {
            let splitBefore = BrowserSplitState(
                primaryTabId: runtime.activeTabId,
                secondaryTabId: runtime.splitTabId,
                ratio: runtime.splitRatio
            )
            if splitBefore.isSplit {
                let remainingIDs = runtime.tabs.map(\.id)
                let reconciled = BrowserTabGroupLogic.reconcileSplitAfterClose(
                    closedTabId: id,
                    state: splitBefore,
                    remainingTabIds: remainingIDs
                )
                runtime.activeTabId = reconciled.primaryTabId
                runtime.splitTabId = reconciled.secondaryTabId
                if runtime.splitTabId == nil { runtime.focusedPane = .primary }
            } else if runtime.activeTabId == id {
                let oldOrderedIdx = ordered.firstIndex(where: { $0.id == id }) ?? 0
                let nextOrdered = BrowserTabGroupLogic.displayOrder(
                    tabs: runtime.tabs,
                    groups: runtime.tabGroups,
                    isPinned: \.isPinned,
                    groupId: \.groupId
                )
                let targetIdx = min(oldOrderedIdx, max(0, nextOrdered.count - 1))
                runtime.activeTabId = nextOrdered[targetIdx].id
            }
        }
        scheduleSave()
    }

    func closeOtherTabs(keeping id: UUID) {
        let doomed = currentRuntime.tabs.filter { $0.id != id && !$0.isPinned }.map(\.id)
        for tabId in doomed {
            closeTab(tabId)
        }
    }

    func reopenClosedTab() {
        let runtime = currentRuntime
        guard let record = runtime.closedTabs.popLast() else { return }
        let validGroup = record.groupId.flatMap { gid in
            runtime.tabGroups.contains(where: { $0.id == gid }) ? gid : nil
        }
        let restored = BrowserTabRecord(
            id: UUID(),
            url: record.url,
            title: record.title,
            isPinned: false,
            isPrivate: false,
            zoom: record.zoom,
            groupId: validGroup,
            isMuted: record.isMuted
        )
        let session = createSession(record: restored, in: runtime)
        runtime.tabs.append(session)
        runtime.activeTabId = session.id
        runtime.focusedPane = .primary
        runtime.extensionHost.notifyTabOpened(session)
        scheduleSave()
    }

    func duplicateTab(_ id: UUID) {
        guard let source = currentRuntime.tabs.first(where: { $0.id == id }) else { return }
        _ = newTab(url: URL(string: source.urlString), isPrivate: source.isPrivate, select: true, groupId: source.groupId)
    }

    func togglePin(_ id: UUID) {
        guard let tab = currentRuntime.tabs.first(where: { $0.id == id }) else { return }
        tab.isPinned.toggle()
        if tab.isPinned { tab.groupId = nil }
        currentRuntime.extensionHost.notifyTabChanged([.pinned], for: tab)
        scheduleSave()
    }

    func toggleMute(_ id: UUID? = nil) {
        guard let tab = id.flatMap({ tid in currentRuntime.tabs.first(where: { $0.id == tid }) }) ?? activeTab else { return }
        tab.setMuted(!tab.isMuted)
    }

    func moveTab(_ sourceID: UUID, before targetID: UUID) {
        let runtime = currentRuntime
        guard let source = runtime.tabs.first(where: { $0.id == sourceID }),
              let target = runtime.tabs.first(where: { $0.id == targetID })
        else { return }
        // Match target's pin & group membership when dropped onto another tab row.
        source.isPinned = target.isPinned
        source.groupId = target.isPinned ? nil : target.groupId
        runtime.tabs = BrowserTabGroupLogic.move(sourceID, before: targetID, in: runtime.tabs)
        scheduleSave()
    }

    // MARK: Tab Groups & Space Binding

    @discardableResult
    func createTabGroup(
        name: String,
        color: BrowserProfileColor = .blue,
        spaceId: String? = nil,
        initialTabId: UUID? = nil
    ) -> BrowserTabGroup {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        let normalizedSpace = spaceId?.trimmingCharacters(in: .whitespacesAndNewlines)
        let group = BrowserTabGroup(
            name: trimmed.isEmpty ? "Group \(currentRuntime.tabGroups.count + 1)" : trimmed,
            color: color,
            spaceId: (normalizedSpace?.isEmpty == false) ? normalizedSpace : nil
        )
        currentRuntime.tabGroups.append(group)
        if let initialTabId, let tab = currentRuntime.tabs.first(where: { $0.id == initialTabId }), !tab.isPrivate {
            tab.isPinned = false
            tab.groupId = group.id
        }
        scheduleSave()
        return group
    }

    func renameTabGroup(id: UUID, name: String, color: BrowserProfileColor) {
        guard let idx = currentRuntime.tabGroups.firstIndex(where: { $0.id == id }) else { return }
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmed.isEmpty { currentRuntime.tabGroups[idx].name = trimmed }
        currentRuntime.tabGroups[idx].color = color
        scheduleSave()
    }

    func updateTabGroup(id: UUID, name: String, color: BrowserProfileColor, spaceId: String?) {
        guard let idx = currentRuntime.tabGroups.firstIndex(where: { $0.id == id }) else { return }
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmed.isEmpty { currentRuntime.tabGroups[idx].name = trimmed }
        currentRuntime.tabGroups[idx].color = color
        let normalizedSpace = spaceId?.trimmingCharacters(in: .whitespacesAndNewlines)
        currentRuntime.tabGroups[idx].spaceId = (normalizedSpace?.isEmpty == false) ? normalizedSpace : nil
        scheduleSave()
    }

    func setTabGroupSpace(id: UUID, spaceId: String?) {
        guard let idx = currentRuntime.tabGroups.firstIndex(where: { $0.id == id }) else { return }
        let normalizedSpace = spaceId?.trimmingCharacters(in: .whitespacesAndNewlines)
        currentRuntime.tabGroups[idx].spaceId = (normalizedSpace?.isEmpty == false) ? normalizedSpace : nil
        scheduleSave()
    }

    func setProfileSpace(id: UUID, spaceId: String?) {
        guard let runtime = runtimes.first(where: { $0.id == id }) else { return }
        let normalizedSpace = spaceId?.trimmingCharacters(in: .whitespacesAndNewlines)
        runtime.spaceId = (normalizedSpace?.isEmpty == false) ? normalizedSpace : nil
        scheduleSave()
    }

    func boundSpaceId(for tab: BrowserTabSession) -> String? {
        guard let runtime = runtimes.first(where: { $0.id == tab.profileID }) else { return nil }
        return BrowserSpaceRoutingLogic.resolvedSpaceId(
            for: tab.record,
            tabGroups: runtime.tabGroups,
            profileSpaceId: runtime.spaceId
        )
    }

    func availableSpaces() -> [API.ChatSpace] {
        app?.system.store.entry(API.listChatSpaces()).data?.spaces ?? []
    }

    func boundSpace(for tab: BrowserTabSession) -> API.ChatSpace? {
        guard let sid = boundSpaceId(for: tab) else { return nil }
        if let exact = app?.system.store.entry(API.getChatSpace(spaceId: sid)).data {
            return exact
        }
        return availableSpaces().first(where: { $0.id == sid })
    }

    func boundSpaceSummary(for tab: BrowserTabSession) -> BrowserSpaceSummary? {
        guard let space = boundSpace(for: tab) else { return nil }
        var summary = BrowserSpaceSummary(space: space)
        if summary.defaultKnowledgeFolder == nil && summary.firstKnowledgeFolder == nil,
           let links = app?.system.store.entry(API.listChatSpaceKnowledgeLinks(spaceId: space.id)).data?.links
        {
            let folderLinks = links.filter { $0.kind == .folder && !$0.path.isEmpty }
            summary.defaultKnowledgeFolder = folderLinks.first(where: \.isDefaultTarget)?.path
            summary.firstKnowledgeFolder = folderLinks.first?.path
        }
        return summary
    }

    struct LinkedSpaceTabGroup: Identifiable {
        let id: String
        let profileId: UUID
        let profileName: String
        let group: BrowserTabGroup?
        let tabs: [BrowserTabSession]
    }

    func linkedTabGroups(forSpaceId spaceId: String) -> [LinkedSpaceTabGroup] {
        var result: [LinkedSpaceTabGroup] = []
        for runtime in runtimes {
            let matchingGroups = runtime.tabGroups.filter { $0.spaceId == spaceId }
            for group in matchingGroups {
                let groupTabs = runtime.tabs.filter { !$0.isPrivate && $0.groupId == group.id }
                result.append(LinkedSpaceTabGroup(
                    id: "\(runtime.id.uuidString)-\(group.id.uuidString)",
                    profileId: runtime.id,
                    profileName: runtime.name,
                    group: group,
                    tabs: groupTabs
                ))
            }
            if runtime.spaceId == spaceId {
                let ungrouped = runtime.tabs.filter { !$0.isPrivate && $0.groupId == nil }
                result.append(LinkedSpaceTabGroup(
                    id: "\(runtime.id.uuidString)-profile",
                    profileId: runtime.id,
                    profileName: runtime.name,
                    group: nil,
                    tabs: ungrouped
                ))
            }
        }
        return result
    }

    func openTabFromSpace(profileId: UUID, tabId: UUID) {
        if activeProfileId != profileId {
            switchProfile(to: profileId)
        }
        selectTab(tabId)
        focusBrowserScreen()
    }

    @discardableResult
    func createLinkedTabGroup(forSpace space: API.ChatSpace, openBrowser: Bool = true) -> BrowserTabGroup {
        let color = BrowserProfileColor.allCases[currentRuntime.tabGroups.count % BrowserProfileColor.allCases.count]
        let group = createTabGroup(name: space.name, color: color, spaceId: space.id)
        if openBrowser {
            _ = newTab(isPrivate: false, select: true, groupId: group.id)
            focusBrowserScreen()
        }
        showToast("Created Browser tab group linked to \(space.name)", tone: .success)
        return group
    }

    private func focusBrowserScreen() {
        guard let controller = app?.keyController else { return }
        if controller.isBrowserActive {
            controller.window?.makeKeyAndOrderFront(nil)
            return
        }
        app?.openVesperTab(path: "/browser", nextTo: controller.window)
    }

    func toggleTabGroupCollapsed(id: UUID) {
        guard let idx = currentRuntime.tabGroups.firstIndex(where: { $0.id == id }) else { return }
        currentRuntime.tabGroups[idx].isCollapsed.toggle()
        scheduleSave()
    }

    func assignTab(_ tabId: UUID, toGroup groupId: UUID?) {
        guard let tab = currentRuntime.tabs.first(where: { $0.id == tabId }) else { return }
        if tab.isPrivate && groupId != nil { return }
        if groupId != nil { tab.isPinned = false }
        tab.groupId = groupId
        scheduleSave()
    }

    func deleteTabGroup(id: UUID, closeTabs: Bool = false) {
        let memberIDs = currentRuntime.tabs.filter { $0.groupId == id }.map(\.id)
        currentRuntime.tabGroups.removeAll { $0.id == id }
        if closeTabs {
            for tid in memberIDs { closeTab(tid) }
        } else {
            for tab in currentRuntime.tabs where tab.groupId == id {
                tab.groupId = nil
            }
        }
        scheduleSave()
    }

    // MARK: Split View (delegated to main shell split-pane tiling)

    func toggleSplitView() {
        app?.keyController?.toggleHorizontalSplit()
    }

    func openInSplitView(tabId: UUID) {
        guard currentRuntime.tabs.contains(where: { $0.id == tabId }) else { return }
        app?.keyController?.splitPane(axis: .horizontal, withPath: "/browser?tab=\(tabId.uuidString)")
    }

    func closeSplitView() {
        app?.keyController?.closeFocusedPane()
    }

    func swapSplitPanes() {
        app?.keyController?.swapSplitPanes()
    }

    func focusSplitPane(_ pane: SplitPane) {
        let runtime = currentRuntime
        guard pane == .primary || isSplitViewActive else { return }
        let previous = activeTab
        runtime.focusedPane = pane
        if let now = activeTab, previous?.id != now.id {
            runtime.extensionHost.notifyTabActivated(now, previous: previous)
        }
    }

    func setSplitRatio(_ ratio: Double) {
        currentRuntime.splitRatio = min(0.8, max(0.2, ratio))
        scheduleSave()
    }
}
