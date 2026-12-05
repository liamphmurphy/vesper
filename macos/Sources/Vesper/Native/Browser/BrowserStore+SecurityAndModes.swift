import AppKit
import Foundation
import VesperCore

extension BrowserStore {
    // MARK: Triggers

    func focusAddressBar() {
        focusAddressBarTick &+= 1
    }

    func triggerAutofillPopover() {
        openAutofillPopoverTick &+= 1
    }

    func triggerExtensionsPopover() {
        openExtensionsPopoverTick &+= 1
    }

    func beginRegionCapture(for tab: BrowserTabSession? = nil) {
        guard let target = tab ?? activeTab, target.hasLoadedPage else {
            showToast("Open a web page first", tone: .error)
            return
        }
        regionCaptureTabId = target.id
    }

    func cancelRegionCapture() {
        regionCaptureTabId = nil
    }

    // MARK: AutoFill Actions

    func savePendingCredential(for tab: BrowserTabSession) {
        guard let pending = tab.pendingCredentialSave else { return }
        let ok = currentRuntime.autofill.saveCredential(
            host: pending.host,
            username: pending.username,
            password: pending.password,
            existingId: pending.existingCredentialId
        )
        tab.pendingCredentialSave = nil
        if ok {
            showToast(pending.isUpdate ? "Updated password for \(pending.host) in Keychain" : "Saved password for \(pending.host) to Keychain", tone: .success)
        } else {
            showToast(currentRuntime.autofill.lastError ?? "Couldn't save to Keychain", tone: .error)
        }
    }

    func dismissPendingCredential(for tab: BrowserTabSession) {
        tab.pendingCredentialSave = nil
    }

    func neverSavePasswords(for host: String, tab: BrowserTabSession?) {
        guard let normalized = BrowserPageGuard.normalizeHost(host) else { return }
        if !currentRuntime.autofillNeverSaveHosts.contains(normalized) {
            currentRuntime.autofillNeverSaveHosts.append(normalized)
            scheduleSave()
        }
        tab?.pendingCredentialSave = nil
        showToast("Won't offer to save passwords for \(normalized)", tone: .neutral)
    }

    func fillCredential(_ credential: BrowserCredential, into tab: BrowserTabSession? = nil) async {
        guard let target = tab ?? activeTab else { return }
        let ok = await currentRuntime.autofill.fill(
            credential,
            into: target.webView,
            requireTouchID: securityConfig.requireTouchIDForAutofill
        )
        if ok {
            showToast("Filled \(credential.username) from Keychain", tone: .success)
        } else if !BrowserAutofillLogic.canAutofill(
            urlString: target.urlString,
            hasOnlySecureContent: target.hasOnlySecureContent
        ) {
            showToast("AutoFill blocked on insecure or mixed-content page", tone: .error)
        } else {
            showToast("AutoFill cancelled or no matching login form found", tone: .neutral)
        }
    }

    func copyCredentialPassword(_ credential: BrowserCredential) async {
        let allowed = await currentRuntime.autofill.authenticateIfRequired(
            requireTouchID: securityConfig.requireTouchIDForAutofill,
            reason: "Copy saved password for \(credential.host)"
        )
        guard allowed else {
            showToast("Authentication required to copy password", tone: .error)
            return
        }
        let pb = NSPasteboard.general
        pb.clearContents()
        pb.setString(credential.password, forType: .string)
        showToast("Copied password for \(credential.host)", tone: .neutral)
    }

    func importApplePasswordsCSV(from url: URL) {
        guard let csv = try? String(contentsOf: url, encoding: .utf8) else {
            showToast("Couldn't read CSV file", tone: .error)
            return
        }
        let count = currentRuntime.autofill.importApplePasswordsCSV(csv)
        if count > 0 {
            showToast("Imported \(count) login\(count == 1 ? "" : "s") into Keychain", tone: .success)
        } else {
            showToast("No valid logins found in CSV (expected Apple Passwords format)", tone: .neutral)
        }
    }

    // MARK: Security, Permissions & Per-Profile Proxy

    func isLockdownActive(for urlString: String, in runtime: BrowserProfileRuntime? = nil) -> Bool {
        let target = runtime ?? currentRuntime
        return BrowserHTTPSGuard.isLockdownActive(
            for: urlString,
            globalEnabled: securityConfig.lockdownModeEnabled,
            enabledHosts: target.lockdownEnabledHosts,
            disabledHosts: target.lockdownDisabledHosts
        )
    }

    func isJavaScriptAllowed(for urlString: String, in runtime: BrowserProfileRuntime? = nil) -> Bool {
        let target = runtime ?? currentRuntime
        return BrowserHTTPSGuard.isJavaScriptAllowed(
            for: urlString,
            disabledHosts: target.javascriptDisabledHosts
        )
    }

    func toggleLockdown(forHost rawHost: String) {
        guard let host = BrowserPageGuard.normalizeHost(rawHost) else { return }
        let runtime = currentRuntime
        if securityConfig.lockdownModeEnabled {
            if let idx = runtime.lockdownDisabledHosts.firstIndex(of: host) {
                runtime.lockdownDisabledHosts.remove(at: idx)
            } else {
                runtime.lockdownDisabledHosts.append(host)
            }
        } else {
            if let idx = runtime.lockdownEnabledHosts.firstIndex(of: host) {
                runtime.lockdownEnabledHosts.remove(at: idx)
            } else {
                runtime.lockdownEnabledHosts.append(host)
            }
        }
        scheduleSave()
        activeTab?.reload()
    }

    func toggleJavaScript(forHost rawHost: String) {
        guard let host = BrowserPageGuard.normalizeHost(rawHost) else { return }
        let runtime = currentRuntime
        if let idx = runtime.javascriptDisabledHosts.firstIndex(of: host) {
            runtime.javascriptDisabledHosts.remove(at: idx)
        } else {
            runtime.javascriptDisabledHosts.append(host)
        }
        scheduleSave()
        activeTab?.reload()
    }

    func allowHTTPFallback(for tab: BrowserTabSession) {
        guard let fallbackURL = tab.pendingHTTPSFallbackURL else { return }
        if let host = fallbackURL.host, let normalized = BrowserPageGuard.normalizeHost(host) {
            if !currentRuntime.httpsOnlyExceptions.contains(normalized) {
                currentRuntime.httpsOnlyExceptions.append(normalized)
                scheduleSave()
            }
        }
        tab.pendingHTTPSFallbackURL = nil
        tab.load(fallbackURL)
    }

    func sitePermission(forHost rawHost: String, kind: BrowserPermissionKind, in runtime: BrowserProfileRuntime? = nil) -> BrowserPermissionSetting {
        let target = runtime ?? currentRuntime
        guard let host = BrowserPageGuard.normalizeHost(rawHost) else { return .ask }
        return target.sitePermissions[host]?[kind.rawValue] ?? .ask
    }

    func setSitePermission(
        host rawHost: String,
        kind: BrowserPermissionKind,
        setting: BrowserPermissionSetting,
        in runtime: BrowserProfileRuntime? = nil
    ) {
        let target = runtime ?? currentRuntime
        guard let host = BrowserPageGuard.normalizeHost(rawHost) else { return }
        var map = target.sitePermissions[host] ?? [:]
        if setting == .ask {
            map.removeValue(forKey: kind.rawValue)
        } else {
            map[kind.rawValue] = setting
        }
        if map.isEmpty {
            target.sitePermissions.removeValue(forKey: host)
        } else {
            target.sitePermissions[host] = map
        }
        scheduleSave()
    }

    func updateProxyConfig(_ config: BrowserProxyConfig, for runtime: BrowserProfileRuntime? = nil) {
        let target = runtime ?? currentRuntime
        target.proxyConfig = config
        BrowserWebViewFactory.applyProxy(config, toProfileID: target.dataStoreID)
        scheduleSave()
        if config.isConfigured {
            showToast("Applied \(config.mode.label) proxy (\(config.host):\(config.port)) for \(target.name)", tone: .success)
        } else {
            showToast("Reset \(target.name) proxy to System Default", tone: .neutral)
        }
    }

    func generateAndFillPassword(for tab: BrowserTabSession? = nil, length: Int = 20, includeSymbols: Bool = true) async {
        let password = BrowserAutofillLogic.generateStrongPassword(length: length, includeSymbols: includeSymbols)
        let pb = NSPasteboard.general
        pb.clearContents()
        pb.setString(password, forType: .string)
        if let target = tab ?? activeTab, target.hasLoadedPage {
            let filled = await currentRuntime.autofill.fillGeneratedPassword(password, into: target.webView)
            showToast(filled ? "Filled & copied strong password" : "Copied strong password to clipboard", tone: .success)
        } else {
            showToast("Copied strong password to clipboard", tone: .success)
        }
    }

    // MARK: Compact Layout & Focus Mode

    func toggleFocusMode() {
        isFocusMode.toggle()
    }

    func setAutoHideOmnibox(_ enabled: Bool) {
        layoutConfig.autoHideOmnibox = enabled
        scheduleSave()
    }

    func setHoverPeekSidebar(_ enabled: Bool) {
        layoutConfig.hoverPeekSidebar = enabled
        scheduleSave()
    }

    func setDefaultZoom(_ zoom: Double) {
        let clamped = BrowserLayoutConfig.clampZoom(zoom)
        layoutConfig.defaultZoom = clamped
        for runtime in runtimes {
            for tab in runtime.tabs {
                let host = BrowserPageGuard.normalizeHost(tab.urlString)
                if let host, runtime.siteZooms[host] != nil {
                    continue
                }
                tab.setZoom(clamped)
            }
        }
        scheduleSave()
    }

    // MARK: Zoom & Ad-Block

    func adjustZoom(delta: Double, for tab: BrowserTabSession? = nil) {
        guard let tab = tab ?? activeTab else { return }
        let next = min(3.0, max(0.3, ((tab.zoom + delta) * 10).rounded() / 10))
        applyZoom(next, to: tab)
    }

    func resetZoom(for tab: BrowserTabSession? = nil) {
        guard let tab = tab ?? activeTab else { return }
        applyZoom(layoutConfig.defaultZoom, to: tab)
    }

    private func applyZoom(_ zoom: Double, to tab: BrowserTabSession) {
        tab.setZoom(zoom)
        guard let runtime = runtimes.first(where: { $0.id == tab.profileID }) else { return }
        if !tab.isPrivate, let host = BrowserPageGuard.normalizeHost(tab.urlString) {
            if abs(zoom - layoutConfig.defaultZoom) < 0.01 {
                runtime.siteZooms.removeValue(forKey: host)
            } else {
                runtime.siteZooms[host] = zoom
            }
            scheduleSave()
        }
    }

    func isAdBlockActive(for urlString: String, in runtime: BrowserProfileRuntime? = nil) -> Bool {
        let target = runtime ?? currentRuntime
        return BrowserContentBlockerRules.isAdBlockActive(
            globalEnabled: adBlockEnabled,
            host: urlString,
            disabledHosts: target.adBlockDisabledHosts
        )
    }

    // MARK: Auto Dark Mode

    var isAppDarkMode: Bool {
        if let app {
            return app.effectiveTheme().mode == .dark
        }
        return AppearanceMonitor.current().mode == .dark
    }

    func darkModeSiteOverride(for urlString: String, in runtime: BrowserProfileRuntime? = nil) -> BrowserDarkModeSiteOverride {
        let target = runtime ?? currentRuntime
        return BrowserDarkModeLogic.siteOverride(for: urlString, overrides: target.darkModeSiteOverrides)
    }

    func effectiveDarkModeState(for urlString: String, in runtime: BrowserProfileRuntime? = nil) -> BrowserDarkModeEffectiveState {
        let target = runtime ?? currentRuntime
        return BrowserDarkModeLogic.effectiveState(
            for: urlString,
            config: darkModeConfig,
            systemIsDark: isAppDarkMode,
            siteOverrides: target.darkModeSiteOverrides
        )
    }

    func setDarkModeMode(_ mode: BrowserDarkModeMode) {
        guard darkModeConfig.mode != mode else { return }
        darkModeConfig.mode = mode
        scheduleSave()
        applyDarkModeToAllTabs()
    }

    func setDarkModeTheme(_ theme: BrowserDarkModeTheme) {
        guard darkModeConfig.theme != theme else { return }
        darkModeConfig.theme = theme
        scheduleSave()
        applyDarkModeToAllTabs()
    }

    func setDarkModeRespectNative(_ enabled: Bool) {
        guard darkModeConfig.respectNativeDarkMode != enabled else { return }
        darkModeConfig.respectNativeDarkMode = enabled
        scheduleSave()
        applyDarkModeToAllTabs()
    }

    func setDarkModeDimImages(_ enabled: Bool) {
        guard darkModeConfig.dimImages != enabled else { return }
        darkModeConfig.dimImages = enabled
        scheduleSave()
        applyDarkModeToAllTabs()
    }

    func setDarkModeBrightness(_ value: Double) {
        let clamped = BrowserDarkModeConfig.clampBrightness(value)
        guard abs(darkModeConfig.brightness - clamped) >= 0.005 else { return }
        darkModeConfig.brightness = clamped
        scheduleSave()
        applyDarkModeToAllTabs()
    }

    func setDarkModeContrast(_ value: Double) {
        let clamped = BrowserDarkModeConfig.clampContrast(value)
        guard abs(darkModeConfig.contrast - clamped) >= 0.005 else { return }
        darkModeConfig.contrast = clamped
        scheduleSave()
        applyDarkModeToAllTabs()
    }

    func resetDarkModeAdjustments() {
        darkModeConfig.brightness = 1.0
        darkModeConfig.contrast = 1.0
        scheduleSave()
        applyDarkModeToAllTabs()
    }

    func setDarkModeSiteOverride(_ override: BrowserDarkModeSiteOverride, forHost rawHost: String) {
        let runtime = currentRuntime
        runtime.darkModeSiteOverrides = BrowserDarkModeLogic.updatingSiteOverride(
            override,
            for: rawHost,
            in: runtime.darkModeSiteOverrides
        )
        scheduleSave()
        applyDarkModeToAllTabs(in: runtime)
    }

    func toggleDarkModeForActiveSite() {
        guard let tab = activeTab, tab.hasLoadedPage,
              let host = BrowserPageGuard.normalizeHost(tab.urlString)
        else { return }
        let next = BrowserDarkModeLogic.toggledSiteOverride(
            for: tab.urlString,
            config: darkModeConfig,
            systemIsDark: isAppDarkMode,
            siteOverrides: currentRuntime.darkModeSiteOverrides,
            currentStatus: tab.darkModeStatus
        )
        setDarkModeSiteOverride(next, forHost: host)
    }

    func handleAppAppearanceChanged() {
        guard darkModeConfig.mode == .auto else { return }
        applyDarkModeToAllTabs()
    }

    private func applyDarkModeToAllTabs(in targetRuntime: BrowserProfileRuntime? = nil) {
        let targets = targetRuntime.map { [$0] } ?? runtimes
        for runtime in targets {
            for tab in runtime.tabs {
                let state = effectiveDarkModeState(for: tab.urlString, in: runtime)
                tab.applyDarkModeState(state, evaluateLive: true)
            }
        }
    }

    func setAdBlockEnabled(_ enabled: Bool) {
        adBlockEnabled = enabled
        scheduleSave()
        Task {
            await recompileAdBlockAndApply()
            activeTab?.reload()
        }
    }

    /// Instantly toggles ad-blocking for one host without recompiling any `WKContentRuleList`.
    func toggleAdBlock(forHost rawHost: String) {
        guard let host = BrowserPageGuard.normalizeHost(rawHost) else { return }
        let runtime = currentRuntime
        if let idx = runtime.adBlockDisabledHosts.firstIndex(of: host) {
            runtime.adBlockDisabledHosts.remove(at: idx)
        } else {
            runtime.adBlockDisabledHosts.append(host)
        }
        scheduleSave()
        applyAdBlockToTabs(in: runtime)
        activeTab?.reload()
    }

    func setAdBlockCategory(_ category: BrowserAdBlockCategory, enabled: Bool) {
        adBlockConfig.setCategory(category, enabled: enabled)
        scheduleSave()
        Task {
            await recompileAdBlockAndApply()
            activeTab?.reload()
        }
    }

    func setYouTubeAdShieldEnabled(_ enabled: Bool) {
        adBlockConfig.youtubeAdShieldEnabled = enabled
        scheduleSave()
        Task {
            await recompileAdBlockAndApply()
            if let tab = activeTab, tab.urlString.lowercased().contains("youtube.com") {
                tab.reload()
            }
        }
    }

    func setAdBlockAutoUpdateEnabled(_ enabled: Bool) {
        adBlockConfig.autoUpdateEnabled = enabled
        scheduleSave()
    }

    func setFilterListEnabled(id: String, enabled: Bool) {
        guard let idx = adBlockConfig.subscriptions.firstIndex(where: { $0.id == id }) else { return }
        adBlockConfig.subscriptions[idx].isEnabled = enabled
        scheduleSave()
        Task {
            await recompileAdBlockAndApply()
        }
    }

    @discardableResult
    func addCustomFilterList(name: String, urlString: String, category: BrowserAdBlockCategory) -> String? {
        guard let validated = BrowserAdBlockConfig.validateSubscriptionURL(urlString) else {
            return "Filter list URL must be a valid https:// address."
        }
        let cleanedName = name.trimmingCharacters(in: .whitespacesAndNewlines)
        let title = cleanedName.isEmpty ? (validated.host ?? "Custom Filter List") : cleanedName
        if adBlockConfig.subscriptions.contains(where: { $0.url.caseInsensitiveCompare(validated.absoluteString) == .orderedSame }) {
            return "That filter list URL is already subscribed."
        }
        let sub = BrowserFilterListSubscription(
            name: title,
            category: category,
            url: validated.absoluteString,
            isBuiltIn: false,
            isEnabled: true
        )
        adBlockConfig.subscriptions.append(sub)
        scheduleSave()
        Task {
            await refreshAdBlockLists(silent: false)
        }
        return nil
    }

    func removeCustomFilterList(id: String) {
        guard let idx = adBlockConfig.subscriptions.firstIndex(where: { $0.id == id && !$0.isBuiltIn }) else { return }
        adBlockConfig.subscriptions.remove(at: idx)
        adBlockEngine.deleteCachedList(for: id)
        scheduleSave()
        Task {
            await recompileAdBlockAndApply(force: true)
        }
    }

    func updateCustomAdBlockRules(_ rules: String) {
        adBlockConfig.customRules = rules
        scheduleSave()
        Task {
            await recompileAdBlockAndApply()
            activeTab?.reload()
        }
    }

    func refreshAdBlockLists(silent: Bool = false) async {
        let result = await adBlockEngine.updateFilterLists(config: adBlockConfig)
        // Merge only subscription fetch metadata back into current `adBlockConfig` so concurrent
        // toggles, custom rules edits, or added/removed lists are never overwritten.
        let byID = Dictionary(uniqueKeysWithValues: result.config.subscriptions.map { ($0.id, $0) })
        for idx in adBlockConfig.subscriptions.indices {
            if let updated = byID[adBlockConfig.subscriptions[idx].id] {
                adBlockConfig.subscriptions[idx].lastUpdatedAt = updated.lastUpdatedAt
                adBlockConfig.subscriptions[idx].ruleCount = updated.ruleCount
                adBlockConfig.subscriptions[idx].lastError = updated.lastError
            }
        }
        if let ts = result.config.lastUpdatedAt {
            adBlockConfig.lastUpdatedAt = ts
        }
        scheduleSave()
        await recompileAdBlockAndApply(force: result.updatedCount > 0)
        if !silent {
            if result.errorCount == 0 && result.updatedCount > 0 {
                showToast("Updated \(result.updatedCount) filter list\(result.updatedCount == 1 ? "" : "s") (\(adBlockEngine.stats.totalActiveRules) rules)", tone: .success)
            } else if result.updatedCount > 0 {
                showToast("Updated \(result.updatedCount) lists (\(result.errorCount) failed)", tone: .neutral)
            } else if result.errorCount > 0 {
                showToast("Couldn't refresh filter lists (check network)", tone: .error)
            }
        }
    }

    func recompileAdBlockAndApply(force: Bool = false) async {
        await adBlockEngine.recompile(enabled: adBlockEnabled, config: adBlockConfig, force: force)
        for runtime in runtimes {
            applyAdBlockToTabs(in: runtime)
        }
    }

    func applyAdBlockToTabs(in runtime: BrowserProfileRuntime) {
        let lists = adBlockEngine.compiledRuleLists
        let script = adBlockEngine.compiledPageScript
        for tab in runtime.tabs {
            let active = isAdBlockActive(for: tab.urlString, in: runtime)
            tab.applyAdBlockState(ruleLists: lists, pageScript: script, activeForCurrentURL: active)
        }
    }
}
