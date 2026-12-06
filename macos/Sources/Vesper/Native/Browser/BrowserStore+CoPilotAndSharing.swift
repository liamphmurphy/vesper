import Foundation
import VesperCore
import WebKit

extension BrowserStore {
    // MARK: Bookmarks & History

    var bookmarkFolders: [String] {
        let set = Set(currentRuntime.bookmarks.compactMap { bm -> String? in
            let trimmed = bm.folder?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            return trimmed.isEmpty ? nil : trimmed
        })
        return set.sorted()
    }

    func isBookmarked(_ urlString: String) -> Bool {
        guard !urlString.isEmpty else { return false }
        return currentRuntime.bookmarks.contains(where: { $0.url == urlString })
    }

    func toggleBookmark(for tab: BrowserTabSession? = nil, folder: String? = nil) {
        guard let tab = tab ?? activeTab, !tab.urlString.isEmpty else { return }
        let runtime = currentRuntime
        if let idx = runtime.bookmarks.firstIndex(where: { $0.url == tab.urlString }) {
            runtime.bookmarks.remove(at: idx)
            showToast("Removed bookmark", tone: .neutral)
        } else {
            let cleanFolder = folder?.trimmingCharacters(in: .whitespacesAndNewlines)
            runtime.bookmarks.insert(
                BrowserBookmark(url: tab.urlString, title: tab.displayTitle, folder: cleanFolder?.isEmpty == true ? nil : cleanFolder),
                at: 0
            )
            showToast("Bookmarked \(tab.displayTitle)", tone: .success)
        }
        scheduleSave()
    }

    func updateBookmark(id: String, title: String, folder: String?) {
        guard let idx = currentRuntime.bookmarks.firstIndex(where: { $0.id == id }) else { return }
        let cleanTitle = title.trimmingCharacters(in: .whitespacesAndNewlines)
        if !cleanTitle.isEmpty { currentRuntime.bookmarks[idx].title = cleanTitle }
        let cleanFolder = folder?.trimmingCharacters(in: .whitespacesAndNewlines)
        currentRuntime.bookmarks[idx].folder = cleanFolder?.isEmpty == true ? nil : cleanFolder
        scheduleSave()
    }

    func removeBookmark(id: String) {
        currentRuntime.bookmarks.removeAll { $0.id == id }
        scheduleSave()
    }

    func clearHistory() {
        currentRuntime.history.removeAll()
        scheduleSave()
    }

    func removeHistoryEntry(id: String) {
        currentRuntime.history.removeAll { $0.id == id }
        scheduleSave()
    }

    func clearBrowsingData(for runtime: BrowserProfileRuntime? = nil) async {
        let target = runtime ?? currentRuntime
        let types = WKWebsiteDataStore.allWebsiteDataTypes()
        let dataStore = BrowserWebViewFactory.store(forProfileID: target.dataStoreID)
        await dataStore.removeData(ofTypes: types, modifiedSince: .distantPast)
        showToast("Cleared cookies & cache for \(target.name)", tone: .neutral)
    }

    // MARK: Server Extension API Integration (Share, Ask, Clip, Never-Share)

    func makeExtensionClient() -> BrowserExtensionClient? {
        guard let conn = app?.connection else { return nil }
        let apiClient = APIClient(baseURL: conn.baseURL, sessionToken: conn.sessionToken)
        return BrowserExtensionClient(baseURL: conn.baseURL) { forceRefresh in
            try await BrowserShareToken.token(using: apiClient, forceRefresh: forceRefresh)
        }
    }

    func refreshExtensionConfig() async {
        guard let client = makeExtensionClient() else { return }
        isRefreshingConfig = true
        defer { isRefreshingConfig = false }
        do {
            let cfg = try await client.fetchConfig()
            extensionConfig = cfg
            let activeById = Dictionary(uniqueKeysWithValues: cfg.shares.map { ($0.id, $0) })
            for runtime in runtimes {
                for tab in runtime.tabs {
                    if let share = tab.activeShare {
                        if let updated = activeById[share.id] {
                            tab.activeShare = updated
                        } else {
                            tab.activeShare = nil
                            tab.shareStartURL = nil
                        }
                    }
                }
            }
            if let follow = followShare {
                followShare = activeById[follow.id]
            }
            if let multi = multiTabShare {
                if let updated = activeById[multi.id] {
                    multiTabShare = updated
                } else {
                    multiTabShare = nil
                    multiTabShareCount = 0
                    multiTabShareTabIDs = []
                }
            }
            updateSharePolling()
        } catch {
            vlog("browser extension config refresh failed: \(error)")
        }
    }

    func pageShareCheck(for tab: BrowserTabSession) -> BrowserPageShareCheck {
        BrowserPageGuard.shareablePage(
            url: tab.urlString,
            isPrivate: tab.isPrivate,
            neverShare: extensionConfig.neverShare
        )
    }

    func startShare(
        for tab: BrowserTabSession,
        chatId: String?,
        personaId: String?,
        until: String,
        includeScreenshot: Bool,
        openInCompanion: Bool = true
    ) async {
        guard let client = makeExtensionClient() else {
            showToast("Connect Vesper before sharing tabs", tone: .error)
            return
        }
        let check = pageShareCheck(for: tab)
        guard check.ok else {
            tab.shareError = check.reason
            showToast(check.reason ?? "This page can't be shared", tone: .error)
            return
        }
        tab.shareError = nil
        let extracted = await tab.extractPageContent()
        let screenshot = includeScreenshot ? await tab.captureSnapshotJPEGBase64() : nil
        let snap = BrowserSnapshotPayload(
            url: extracted.url,
            title: extracted.title,
            text: extracted.text,
            screenshot: screenshot,
            incognito: tab.isPrivate
        )
        let req = BrowserShareStartRequest(
            snapshot: snap,
            chatId: chatId,
            personaId: personaId,
            tabId: tab.id.uuidString,
            until: until,
            includeScreenshot: includeScreenshot
        )
        do {
            let share = try await client.startShare(req)
            tab.activeShare = share
            tab.shareStartURL = extracted.url
            updateSharePolling()
            if openInCompanion {
                app?.keyController?.openCompanionChat(share.chatId)
            }
            showToast("Sharing tab with \(share.chatTitle.isEmpty ? "chat" : share.chatTitle)", tone: .success)
        } catch {
            let msg = (error as? APIError)?.userMessage ?? error.localizedDescription
            tab.shareError = msg
            showToast(msg, tone: .error)
        }
    }

    func sendSnapshot(for tab: BrowserTabSession) async {
        guard let share = tab.activeShare, let client = makeExtensionClient() else { return }
        let check = pageShareCheck(for: tab)
        guard check.ok else {
            await stopShare(for: tab, reason: "never_share")
            return
        }
        let extracted = await tab.extractPageContent()
        let screenshot = share.includeScreenshot ? await tab.captureSnapshotJPEGBase64() : nil
        let snap = BrowserSnapshotPayload(
            url: extracted.url,
            title: extracted.title,
            text: extracted.text,
            screenshot: screenshot,
            incognito: tab.isPrivate
        )
        do {
            let updated = try await client.sendSnapshot(shareId: share.id, snapshot: snap)
            tab.activeShare = updated
        } catch {
            vlog("browser share snapshot failed: \(error)")
        }
    }

    func stopShare(for tab: BrowserTabSession, reason: String = "person") async {
        guard let share = tab.activeShare else { return }
        tab.activeShare = nil
        tab.shareStartURL = nil
        if tab.coPilotState != nil {
            tab.clearCoPilotOverlay()
            tab.coPilotState = nil
            tab.coPilotMaxElements = BrowserCoPilotLogic.defaultMaxElements
            tab.coPilotStatusText = nil
            tab.pendingCoPilotGate = nil
            updateCoPilotPolling()
        }
        updateSharePolling()
        guard let client = makeExtensionClient() else { return }
        do {
            _ = try await client.stopShare(shareId: share.id, reason: reason)
            if reason == "person" {
                showToast("Stopped sharing tab", tone: .neutral)
            }
        } catch {
            vlog("browser share stop failed: \(error)")
        }
    }

    func addNeverShare(host: String) async {
        guard let client = makeExtensionClient() else { return }
        do {
            extensionConfig = try await client.addNeverShare(host: host)
            var revokedCoPilotTabs: [BrowserTabSession] = []
            for runtime in runtimes {
                for tab in runtime.tabs {
                    if !pageShareCheck(for: tab).ok {
                        if tab.activeShare != nil {
                            tab.activeShare = nil
                            tab.shareStartURL = nil
                        }
                        if tab.coPilotState?.enabled == true {
                            revokedCoPilotTabs.append(tab)
                        }
                    }
                }
            }
            for tab in revokedCoPilotTabs {
                await disableCoPilot(for: tab, reason: "never_share")
            }
            updateSharePolling()
            showToast("Added \(host) to never-share list", tone: .neutral)
        } catch {
            showToast((error as? APIError)?.userMessage ?? error.localizedDescription, tone: .error)
        }
    }

    func removeNeverShare(host: String) async {
        guard let client = makeExtensionClient() else { return }
        do {
            extensionConfig = try await client.removeNeverShare(host: host)
            showToast("Removed \(host) from never-share list", tone: .neutral)
        } catch {
            showToast((error as? APIError)?.userMessage ?? error.localizedDescription, tone: .error)
        }
    }

    // MARK: Co-Pilot Browser Mode (Per-Tab Opt-In Delegation)

    func enableCoPilot(
        for tab: BrowserTabSession,
        chatId: String?,
        personaId: String?
    ) async {
        guard let apiClient = app?.system.store.client else {
            showToast("Connect Vesper before enabling Co-Pilot", tone: .error)
            return
        }
        let check = pageShareCheck(for: tab)
        guard check.ok else {
            tab.shareError = check.reason
            showToast(check.reason ?? "This page can't be delegated to Co-Pilot", tone: .error)
            return
        }

        // Ensure this tab has an active share with the target chat (or new persona chat) before enabling Co-Pilot.
        let needsShare = tab.activeShare == nil
            || personaId != nil
            || (chatId != nil && tab.activeShare?.chatId != chatId)
        if needsShare {
            await startShare(
                for: tab,
                chatId: chatId,
                personaId: personaId,
                until: "stop",
                includeScreenshot: true,
                openInCompanion: true
            )
        }
        guard let share = tab.activeShare else { return }

        let req = BrowserCoPilotToggleRequest(
            enabled: true,
            paused: false,
            shareId: share.id,
            tabId: tab.id.uuidString,
            url: tab.urlString,
            title: tab.displayTitle
        )
        do {
            let res = try await apiClient.send(BrowserCoPilotAPI.setCoPilot(chatId: share.chatId, request: req))
            tab.coPilotState = res.copilot
            tab.coPilotMaxElements = BrowserCoPilotLogic.defaultMaxElements
            tab.coPilotStatusText = nil
            tab.pendingCoPilotGate = nil
            // Keep local share state in sync with the server's until='stop' upgrade so same-site navigation doesn't drop Co-Pilot.
            if tab.activeShare?.id == res.copilot.shareId {
                tab.activeShare?.until = "stop"
                tab.activeShare?.copilotEnabled = res.copilot.enabled
                tab.activeShare?.copilotPaused = res.copilot.paused
                tab.activeShare?.copilotPauseReason = res.copilot.pauseReason
            }
            updateCoPilotPolling()
            app?.keyController?.openCompanionChat(res.copilot.chatId)
            let label = res.copilot.chatTitle.isEmpty ? "chat" : res.copilot.chatTitle
            showToast("Co-Pilot active on this tab for \(label)", tone: .success)
        } catch {
            let msg = (error as? APIError)?.userMessage ?? error.localizedDescription
            tab.shareError = msg
            showToast(msg, tone: .error)
        }
    }

    func disableCoPilot(for tab: BrowserTabSession, reason: String? = nil) async {
        let previous = tab.coPilotState
        let shareId = previous?.shareId.isEmpty == false ? previous?.shareId : tab.activeShare?.id
        let chatId = previous?.chatId.isEmpty == false ? previous?.chatId : tab.activeShare?.chatId

        tab.clearCoPilotOverlay()
        tab.coPilotState = nil
        tab.coPilotMaxElements = BrowserCoPilotLogic.defaultMaxElements
        tab.coPilotStatusText = nil
        tab.pendingCoPilotGate = nil
        updateCoPilotPolling()

        guard let apiClient = app?.system.store.client, let chatId, !chatId.isEmpty else { return }
        let req = BrowserCoPilotToggleRequest(
            enabled: false,
            shareId: shareId,
            tabId: tab.id.uuidString
        )
        do {
            _ = try await apiClient.send(BrowserCoPilotAPI.setCoPilot(chatId: chatId, request: req))
            if reason == "never_share" {
                showToast("Co-Pilot stopped — entered protected site", tone: .neutral)
            } else if reason == nil || reason == "person" {
                showToast("Co-Pilot stopped for this tab", tone: .neutral)
            }
        } catch {
            vlog("browser copilot disable failed: \(error)")
        }
    }

    func takeOverCoPilot(for tab: BrowserTabSession, resume: Bool) async {
        guard let state = tab.coPilotState, let apiClient = app?.system.store.client else { return }
        if !resume {
            tab.clearCoPilotOverlay()
            tab.coPilotStatusText = nil
            tab.pendingCoPilotGate = nil
        }
        let req = BrowserCoPilotTakeOverRequest(
            shareId: state.shareId.isEmpty ? nil : state.shareId,
            chatId: state.chatId.isEmpty ? nil : state.chatId,
            tabId: tab.id.uuidString,
            resume: resume
        )
        do {
            let res = try await apiClient.send(BrowserCoPilotAPI.takeOver(req))
            tab.coPilotState = res.copilot
            updateCoPilotPolling()
            showToast(
                resume ? "Resumed Co-Pilot on this tab" : "You have control — Co-Pilot paused",
                tone: .neutral
            )
        } catch {
            showToast((error as? APIError)?.userMessage ?? error.localizedDescription, tone: .error)
        }
    }

    func decideCoPilotGate(
        _ command: BrowserCoPilotCommand,
        approved: Bool,
        for tab: BrowserTabSession
    ) async {
        guard let apiClient = app?.system.store.client else { return }
        if tab.pendingCoPilotGate?.id == command.id {
            tab.pendingCoPilotGate = nil
        }
        do {
            _ = try await apiClient.send(BrowserCoPilotAPI.decide(commandId: command.id, approved: approved))
            if approved {
                tab.coPilotStatusText = BrowserCoPilotLogic.actionStatusText(for: command)
                await pollCoPilotCommands()
            } else {
                showToast("Denied Co-Pilot action", tone: .neutral)
            }
        } catch {
            showToast((error as? APIError)?.userMessage ?? error.localizedDescription, tone: .error)
        }
    }

    private func updateCoPilotPolling() {
        if !anyActiveCoPilot {
            coPilotPollTask?.cancel()
            coPilotPollTask = nil
            return
        }
        guard coPilotPollTask == nil else { return }
        coPilotPollTask = Task { @MainActor [weak self] in
            while let self, !Task.isCancelled, self.anyActiveCoPilot {
                await self.pollCoPilotCommands()
                try? await Task.sleep(for: .milliseconds(350))
            }
            self?.coPilotPollTask = nil
        }
    }

    private func findCoPilotTab(tabId: String, shareId: String) -> BrowserTabSession? {
        for runtime in runtimes {
            for tab in runtime.tabs {
                if !tabId.isEmpty && tab.id.uuidString == tabId {
                    return tab
                }
                if !shareId.isEmpty && (tab.coPilotState?.shareId == shareId || tab.activeShare?.id == shareId) {
                    return tab
                }
            }
        }
        return nil
    }

    private func pollCoPilotCommands() async {
        guard anyActiveCoPilot, let apiClient = app?.system.store.client else { return }
        do {
            let pending = try await apiClient.send(BrowserCoPilotAPI.pending())

            let sessionsByTabId = Dictionary(pending.sessions.map { ($0.tabId, $0) }, uniquingKeysWith: { first, _ in first })
            let sessionsByShareId = Dictionary(pending.sessions.map { ($0.shareId, $0) }, uniquingKeysWith: { first, _ in first })

            for runtime in runtimes {
                for tab in runtime.tabs where tab.coPilotState?.enabled == true {
                    let matched = sessionsByTabId[tab.id.uuidString]
                        ?? tab.coPilotState.flatMap { sessionsByShareId[$0.shareId] }
                    if let updated = matched, updated.enabled {
                        tab.coPilotState = updated
                        if updated.paused {
                            tab.clearCoPilotOverlay()
                            tab.pendingCoPilotGate = nil
                        }
                    } else {
                        tab.clearCoPilotOverlay()
                        tab.coPilotState = nil
                        tab.coPilotMaxElements = BrowserCoPilotLogic.defaultMaxElements
                        tab.coPilotStatusText = nil
                        tab.pendingCoPilotGate = nil
                    }
                }
            }

            // Surface awaiting_approval gates per tab.
            var gatesByTab: [UUID: BrowserCoPilotCommand] = [:]
            for cmd in pending.commands where cmd.status == "awaiting_approval" {
                if let tab = findCoPilotTab(tabId: cmd.tabId, shareId: cmd.shareId),
                   gatesByTab[tab.id] == nil
                {
                    gatesByTab[tab.id] = cmd
                }
            }
            for runtime in runtimes {
                for tab in runtime.tabs {
                    tab.pendingCoPilotGate = gatesByTab[tab.id]
                }
            }

            // Dispatch pending / approved commands sequentially per tab.
            for cmd in pending.commands where cmd.status == "pending" || cmd.status == "approved" {
                guard !inFlightCoPilotCommandIds.contains(cmd.id) else { continue }
                guard let tab = findCoPilotTab(tabId: cmd.tabId, shareId: cmd.shareId),
                      let state = tab.coPilotState,
                      state.enabled,
                      !state.paused,
                      !inFlightCoPilotTabIds.contains(tab.id)
                else { continue }
                inFlightCoPilotCommandIds.insert(cmd.id)
                inFlightCoPilotTabIds.insert(tab.id)
                Task { @MainActor [weak self] in
                    await self?.executeCoPilotCommand(cmd, on: tab)
                }
            }

            updateCoPilotPolling()
        } catch {
            // Keep polling on transient network blips.
        }
    }

    private func waitForCoPilotTabSettle(_ tab: BrowserTabSession, maxWaitMs: Int = 5_000) async {
        var waited = 0
        while tab.isLoading,
              waited < maxWaitMs,
              tab.coPilotState?.enabled == true,
              tab.coPilotState?.paused != true
        {
            try? await Task.sleep(for: .milliseconds(100))
            waited += 100
        }
    }

    private func executeCoPilotCommand(_ command: BrowserCoPilotCommand, on tab: BrowserTabSession) async {
        defer {
            inFlightCoPilotCommandIds.remove(command.id)
            inFlightCoPilotTabIds.remove(tab.id)
            tab.coPilotStatusText = nil
        }
        guard let apiClient = app?.system.store.client else { return }

        // Enforce never-share before executing any command.
        if !pageShareCheck(for: tab).ok {
            await disableCoPilot(for: tab, reason: "never_share")
            return
        }

        // Preserve max_elements across the tab's Co-Pilot session so actions don't revert to a lower cap.
        if let explicitMax = command.explicitMaxElementsArg {
            tab.coPilotMaxElements = explicitMax
        }
        let effectiveMaxElements = command.explicitMaxElementsArg ?? tab.coPilotMaxElements

        tab.coPilotStatusText = BrowserCoPilotLogic.actionStatusText(for: command)

        let result: BrowserCoPilotCommandResult
        switch command.kind.lowercased() {
        case "observe":
            await waitForCoPilotTabSettle(tab, maxWaitMs: 3_000)
            guard tab.coPilotState?.enabled == true, tab.coPilotState?.paused != true else { return }
            if !pageShareCheck(for: tab).ok {
                await disableCoPilot(for: tab, reason: "never_share")
                return
            }
            let obs = await tab.evaluateCoPilotObserve(maxElements: effectiveMaxElements)
            let shot = command.includeScreenshotArg ? await tab.captureSnapshotJPEGBase64() : nil
            result = BrowserCoPilotCommandResult(
                ok: true,
                url: obs.url,
                title: obs.title,
                text: obs.text,
                screenshot: shot,
                elements: obs.elements,
                captchaDetected: obs.captchaDetected,
                captchaReason: obs.captchaReason,
                actionSummary: "Observed \(obs.elements.count) interactive elements",
                error: ""
            )

        case "wait":
            let ms = max(100, min(10_000, command.waitMsArg ?? 500))
            try? await Task.sleep(for: .milliseconds(ms))
            await waitForCoPilotTabSettle(tab, maxWaitMs: 3_000)
            guard tab.coPilotState?.enabled == true, tab.coPilotState?.paused != true else { return }
            if !pageShareCheck(for: tab).ok {
                await disableCoPilot(for: tab, reason: "never_share")
                return
            }
            let obs = await tab.evaluateCoPilotObserve(maxElements: effectiveMaxElements)
            let shot = await tab.captureSnapshotJPEGBase64()
            result = BrowserCoPilotCommandResult(
                ok: true,
                url: obs.url,
                title: obs.title,
                text: obs.text,
                screenshot: shot,
                elements: obs.elements,
                captchaDetected: obs.captchaDetected,
                captchaReason: obs.captchaReason,
                actionSummary: "Waited \(ms)ms",
                error: ""
            )

        case "navigate":
            let rawURL = command.urlArg?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            let destCheck = BrowserPageGuard.shareablePage(
                url: rawURL,
                isPrivate: tab.isPrivate,
                neverShare: extensionConfig.neverShare
            )
            if !destCheck.ok {
                result = BrowserCoPilotCommandResult(
                    ok: false,
                    url: tab.urlString,
                    title: tab.displayTitle,
                    error: destCheck.reason ?? "Destination URL is blocked by never-share policy."
                )
            } else if let destURL = URL(string: rawURL) {
                tab.load(destURL)
                try? await Task.sleep(for: .milliseconds(250))
                await waitForCoPilotTabSettle(tab, maxWaitMs: 5_000)
                guard tab.coPilotState?.enabled == true, tab.coPilotState?.paused != true else { return }
                if !pageShareCheck(for: tab).ok {
                    await disableCoPilot(for: tab, reason: "never_share")
                    return
                }
                let obs = await tab.evaluateCoPilotObserve(maxElements: effectiveMaxElements)
                let shot = await tab.captureSnapshotJPEGBase64()
                result = BrowserCoPilotCommandResult(
                    ok: true,
                    url: obs.url,
                    title: obs.title,
                    text: obs.text,
                    screenshot: shot,
                    elements: obs.elements,
                    captchaDetected: obs.captchaDetected,
                    captchaReason: obs.captchaReason,
                    actionSummary: "Navigated to \(rawURL)",
                    error: ""
                )
            } else {
                result = BrowserCoPilotCommandResult(
                    ok: false,
                    url: tab.urlString,
                    title: tab.displayTitle,
                    error: "Invalid destination URL: \(rawURL)"
                )
            }

        case "click", "type", "select", "scroll":
            let actionOut = await tab.evaluateCoPilotAction(
                kind: command.kind,
                markId: command.markId,
                text: command.textArg,
                value: command.valueArg,
                submit: command.submitArg,
                deltaY: command.deltaYArg
            )
            if !actionOut.ok {
                // Keep existing DOM markers and stored elements intact on failure so callers can retry without desync.
                result = BrowserCoPilotCommandResult(
                    ok: false,
                    url: tab.urlString,
                    title: tab.displayTitle,
                    actionSummary: actionOut.actionSummary,
                    error: actionOut.error
                )
            } else {
                tab.coPilotStatusText = actionOut.actionSummary.isEmpty
                    ? BrowserCoPilotLogic.actionStatusText(for: command)
                    : actionOut.actionSummary
                try? await Task.sleep(for: .milliseconds(250))
                await waitForCoPilotTabSettle(tab, maxWaitMs: 5_000)
                guard tab.coPilotState?.enabled == true, tab.coPilotState?.paused != true else { return }
                if !pageShareCheck(for: tab).ok {
                    await disableCoPilot(for: tab, reason: "never_share")
                    return
                }
                let obs = await tab.evaluateCoPilotObserve(maxElements: effectiveMaxElements)
                let shot = await tab.captureSnapshotJPEGBase64()
                result = BrowserCoPilotCommandResult(
                    ok: true,
                    url: obs.url,
                    title: obs.title,
                    text: obs.text,
                    screenshot: shot,
                    elements: obs.elements,
                    captchaDetected: obs.captchaDetected,
                    captchaReason: obs.captchaReason,
                    actionSummary: actionOut.actionSummary,
                    error: ""
                )
            }

        default:
            result = BrowserCoPilotCommandResult(
                ok: false,
                url: tab.urlString,
                title: tab.displayTitle,
                error: "Unsupported Co-Pilot command: \(command.kind)"
            )
        }

        if result.captchaDetected {
            tab.clearCoPilotOverlay()
            tab.coPilotState?.paused = true
            tab.coPilotState?.pauseReason = "captcha"
            tab.pendingCoPilotGate = nil
            showToast("Co-Pilot paused for CAPTCHA — please complete it directly", tone: .neutral)
        }

        do {
            _ = try await apiClient.send(BrowserCoPilotAPI.submitResult(commandId: command.id, result: result))
        } catch {
            vlog("browser copilot submitResult failed: \(error)")
        }
    }

    private func updateSharePolling() {
        if !anyActiveShare {
            sharePollTask?.cancel()
            sharePollTask = nil
            return
        }
        guard sharePollTask == nil else { return }
        sharePollTask = Task { @MainActor [weak self] in
            while let self, !Task.isCancelled, self.anyActiveShare {
                try? await Task.sleep(for: .seconds(5))
                guard !Task.isCancelled else { return }
                await self.pollActiveShares()
            }
            self?.sharePollTask = nil
        }
    }

    private func pollActiveShares() async {
        guard let client = makeExtensionClient() else { return }
        for runtime in runtimes {
            for tab in runtime.tabs {
                guard let share = tab.activeShare else { continue }
                do {
                    let updated = try await client.getShare(id: share.id)
                    if updated.stoppedAt != nil {
                        tab.activeShare = nil
                        tab.shareStartURL = nil
                        if tab.coPilotState != nil {
                            tab.clearCoPilotOverlay()
                            tab.coPilotState = nil
                            tab.coPilotStatusText = nil
                            tab.pendingCoPilotGate = nil
                            updateCoPilotPolling()
                        }
                    } else {
                        tab.activeShare = updated
                    }
                } catch {
                    // Keep trying on transient network blips.
                }
            }
        }
        if let follow = followShare {
            if let updated = try? await client.getShare(id: follow.id) {
                if updated.stoppedAt != nil {
                    followShare = nil
                } else {
                    followShare = updated
                }
            }
        }
        if let multi = multiTabShare {
            if let updated = try? await client.getShare(id: multi.id) {
                if updated.stoppedAt != nil {
                    multiTabShare = nil
                    multiTabShareCount = 0
                    multiTabShareTabIDs = []
                } else {
                    multiTabShare = updated
                }
            }
        }
        if !anyActiveShare {
            sharePollTask?.cancel()
            sharePollTask = nil
        }
    }

    // MARK: Companion Auto-Follow & Multi-Tab Sharing

    func setAutoFollowCompanionTab(_ enabled: Bool) {
        layoutConfig.autoFollowCompanionTab = enabled
        scheduleSave()
        if enabled {
            scheduleAutoFollowSync()
            showToast("Companion will follow your active tab (Private & protected sites skipped)", tone: .success)
        } else {
            autoFollowTask?.cancel()
            autoFollowTask = nil
            followPausedReason = nil
            Task { await stopFollowShare(reason: "person") }
        }
    }

    func scheduleAutoFollowSync() {
        guard layoutConfig.autoFollowCompanionTab else { return }
        autoFollowTask?.cancel()
        autoFollowTask = Task { @MainActor [weak self] in
            try? await Task.sleep(for: .milliseconds(350))
            guard !Task.isCancelled else { return }
            await self?.syncAutoFollowNow()
        }
    }

    func syncAutoFollowNow() async {
        guard layoutConfig.autoFollowCompanionTab else { return }
        guard let tab = activeTab else { return }
        let isCompanionOpen = app?.keyController?.isCompanionInspectorOpen ?? false

        if !isCompanionOpen {
            followPausedReason = "Open Companion Chat to auto-follow"
            return
        }
        if tab.isPrivate {
            followPausedReason = "Paused on Private tab"
            return
        }
        let check = pageShareCheck(for: tab)
        if !BrowserMultiTabShareLogic.isAutoFollowEligible(
            urlString: tab.urlString,
            isPrivate: tab.isPrivate,
            isCompanionOpen: isCompanionOpen,
            neverShare: extensionConfig.neverShare
        ) {
            followPausedReason = (check.isUserBlocked || check.host != nil)
                ? "Paused on protected site"
                : "Paused (no web page)"
            return
        }

        guard let client = makeExtensionClient() else { return }
        followPausedReason = nil
        let targetChatId = app?.keyController?.companionChatId
        let extracted = await tab.extractPageContent()
        let snap = BrowserSnapshotPayload(
            url: extracted.url,
            title: extracted.title,
            text: extracted.text,
            screenshot: nil,
            incognito: false
        )

        // Reuse the active follow share when targeting the same chat so tab switching doesn't spam chat messages.
        if let existing = followShare,
           existing.stoppedAt == nil,
           (targetChatId == nil || existing.chatId == targetChatId)
        {
            do {
                let updated = try await client.sendSnapshot(shareId: existing.id, snapshot: snap)
                followShare = updated
                updateSharePolling()
                return
            } catch {
                followShare = nil
            }
        }

        let spacePersonaId = boundSpace(for: tab)?.personaId
        let req = BrowserShareStartRequest(
            snapshot: snap,
            chatId: targetChatId,
            personaId: targetChatId == nil ? spacePersonaId : nil,
            tabId: "follow-\(currentRuntime.id.uuidString.prefix(8))",
            until: "stop",
            includeScreenshot: false
        )
        do {
            let share = try await client.startShare(req)
            followShare = share
            updateSharePolling()
            if targetChatId == nil {
                app?.keyController?.openCompanionChat(share.chatId)
            }
        } catch {
            vlog("browser auto-follow share failed: \(error)")
        }
    }

    func stopFollowShare(reason: String = "person") async {
        guard let share = followShare else { return }
        followShare = nil
        followPausedReason = nil
        updateSharePolling()
        guard let client = makeExtensionClient() else { return }
        _ = try? await client.stopShare(shareId: share.id, reason: reason)
    }

    func shareMultipleTabs(
        _ tabs: [BrowserTabSession],
        groupName: String? = nil,
        chatId: String?,
        personaId: String?,
        includeScreenshot: Bool = true,
        openInCompanion: Bool = true
    ) async {
        guard let client = makeExtensionClient() else {
            showToast("Connect Vesper before sharing tabs", tone: .error)
            return
        }
        guard !tabs.isEmpty else {
            showToast("Pick at least one tab to share", tone: .neutral)
            return
        }

        var inputs: [BrowserMultiTabInput] = []
        var firstShareableTab: BrowserTabSession?
        for tab in tabs {
            if tab.isPrivate || !tab.hasLoadedPage {
                inputs.append(BrowserMultiTabInput(
                    tabId: tab.id,
                    url: tab.urlString,
                    title: tab.displayTitle,
                    text: "",
                    isPrivate: tab.isPrivate
                ))
                continue
            }
            let extracted = await tab.extractPageContent()
            inputs.append(BrowserMultiTabInput(
                tabId: tab.id,
                url: extracted.url,
                title: extracted.title,
                text: extracted.text,
                isPrivate: tab.isPrivate
            ))
            if firstShareableTab == nil && pageShareCheck(for: tab).ok {
                firstShareableTab = tab
            }
        }

        guard let bundle = BrowserMultiTabShareLogic.buildBundle(
            tabs: inputs,
            groupName: groupName,
            neverShare: extensionConfig.neverShare
        ) else {
            showToast("None of the selected tabs can be shared (Private or protected sites)", tone: .error)
            return
        }

        let screenshotTab = tabs.first(where: { $0.id == activeTab?.id && bundle.includedTabIDs.contains($0.id) })
            ?? firstShareableTab
        let screenshot = includeScreenshot ? await screenshotTab?.captureSnapshotJPEGBase64() : nil
        let snap = BrowserSnapshotPayload(
            url: bundle.primaryURL,
            title: bundle.title,
            text: bundle.combinedText,
            screenshot: screenshot,
            incognito: false
        )
        let req = BrowserShareStartRequest(
            snapshot: snap,
            chatId: chatId,
            personaId: personaId,
            tabId: "multi-\(UUID().uuidString.prefix(12))",
            until: "stop",
            includeScreenshot: includeScreenshot && screenshot != nil
        )
        do {
            let share = try await client.startShare(req)
            // Clear stale single-tab shares pointing at the same chat since the server replaced them.
            for runtime in runtimes {
                for tab in runtime.tabs where tab.activeShare?.chatId == share.chatId {
                    tab.activeShare = nil
                    tab.shareStartURL = nil
                }
            }
            multiTabShare = share
            multiTabShareCount = bundle.includedCount
            multiTabShareTabIDs = Set(bundle.includedTabIDs)
            updateSharePolling()
            if openInCompanion {
                app?.keyController?.openCompanionChat(share.chatId)
            }
            let skipNote = bundle.skippedCount > 0 ? " (\(bundle.skippedCount) skipped)" : ""
            showToast("Shared \(bundle.includedCount) tab\(bundle.includedCount == 1 ? "" : "s") with \(share.chatTitle.isEmpty ? "chat" : share.chatTitle)\(skipNote)", tone: .success)
        } catch {
            let msg = (error as? APIError)?.userMessage ?? error.localizedDescription
            showToast(msg, tone: .error)
        }
    }

    func shareTabGroup(_ group: BrowserTabGroup, openInCompanion: Bool = true) async {
        let groupTabs = currentRuntime.tabs.filter { $0.groupId == group.id && !$0.isPrivate && $0.hasLoadedPage }
        guard !groupTabs.isEmpty else {
            showToast("No shareable tabs in \(group.name)", tone: .neutral)
            return
        }
        let companionId = app?.keyController?.companionChatId
        let spacePersonaId: String? = group.spaceId.flatMap { sid in
            availableSpaces().first(where: { $0.id == sid })?.personaId
        }
        await shareMultipleTabs(
            groupTabs,
            groupName: group.name,
            chatId: companionId,
            personaId: companionId == nil ? spacePersonaId : nil,
            includeScreenshot: true,
            openInCompanion: openInCompanion
        )
    }

    func stopMultiTabShare(reason: String = "person") async {
        guard let share = multiTabShare else { return }
        multiTabShare = nil
        multiTabShareCount = 0
        multiTabShareTabIDs = []
        updateSharePolling()
        guard let client = makeExtensionClient() else { return }
        _ = try? await client.stopShare(shareId: share.id, reason: reason)
        if reason == "person" {
            showToast("Stopped multi-tab share", tone: .neutral)
        }
    }
}
