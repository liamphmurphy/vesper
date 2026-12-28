import AppKit
import SwiftUI
import VesperCore

extension Services {
    func configureSystemUI() {
        if settings.tray.enabled { tray.ensure() }
        shortcuts.setHandler(.quickCapture) { [weak self] in self?.capture.show() }
        shortcuts.setHandler(.showHide) { DesktopHost.emit(["action": "toggle"]) }
        shortcuts.setHandler(.screenshot) { [weak self] in self?.screenshot.start() }
        shortcuts.setHandler(.newWisp) { [weak self] in self?.openWispComposer() }
        _ = shortcuts.apply(settings)
        refreshTray()
        Task { [weak self] in
            try? await Task.sleep(for: .seconds(30))
            while let self {
                await self.maintenance()
                try? await Task.sleep(for: .seconds(1800))
            }
        }
    }

    func cleanup() {
        shortcuts.unregisterAll()
        tray.destroy()
        for dir in temporaryFiles { try? FileManager.default.removeItem(at: dir) }
    }

    func offerScreenshot(_ path: String, temporaryDirectory: URL) {
        temporaryFiles.append(temporaryDirectory)
        DesktopHost.emit(["action": "screenshot", "file": path])
    }

    func applyCompanionSettings() {
        bonjour.update(enabled: settings.stack.companionEnabled, port: settings.stack.companionPort)
    }

    func refreshTray() {
        guard tray.isActive else { return }
        let health = stack?.health ?? StackHealth(phase: .running, title: "Vesper is running")
        tray.render(TrayMenuInput(
            health: health, localStack: stack != nil, items: items, runs: liveRuns,
            pausedByVesper: pausedByVesper.count,
            quickCapture: ShortcutSetting(enabled: settings.quickCapture.enabled, shortcut: settings.quickCapture.shortcut),
            screenshot: ShortcutSetting(enabled: settings.screenshot.enabled, shortcut: settings.screenshot.shortcut),
            notice: power.easingOffNotice), count: badgeCount, showBadge: settings.tray.showCount,
            wisps: wispTray, wispShortcutError: shortcuts.wispError)
    }

    func perform(_ action: TrayAction) {
        switch action {
        case .open: DesktopHost.emit(["action": "activate"])
        case .openHref(let path) where path == WispTray.composerURL.absoluteString: openWispComposer()
        case .openHref(let path): DesktopHost.emit(["open": path])
        case .quickCapture: capture.show()
        case .screenshot: screenshot.start()
        case .pauseRuns: Task { await pauseRuns(RunLogic.pausableRuns(liveRuns)) }
        case .resumeRuns: Task { await resumeRuns() }
        case .restartStack: Task { await stack?.restart() }
        case .showLogs: handle("logs")
        case .preferences: DesktopHost.emit(["open": "/settings"])
        case .quit: handle("quit")
        }
    }

    private func openWispComposer() {
        if wispTray.isEnabled {
            WispTray.openComposer()
        } else {
            DesktopHost.emit(["open": WispTray.settingsPath])
        }
    }

    func confirmQuit() async -> Bool {
        let active = liveRuns.filter(RunLogic.isActive)
        guard PowerLogic.shouldConfirmQuit(settings.power, stackRunning: stack?.isProcessRunning ?? false, hasActiveRuns: !active.isEmpty) else {
            return true
        }
        let alert = NSAlert()
        alert.alertStyle = .warning
        alert.messageText = "Runs are still working."
        alert.informativeText = "Quitting Vesper stops the local stack and interrupts \(active.count == 1 ? "the run" : "\(active.count) runs")."
        alert.addButton(withTitle: "Quit")
        alert.addButton(withTitle: "Cancel")
        NSApp.activate()
        return alert.runModal() == .alertFirstButtonReturn
    }

    func prepareToQuit() async -> Bool {
        guard await confirmQuit() else { return false }
        return await VirtualMachineLibrary.shared.prepareToQuit()
    }

    func handle(_ command: String) {
        switch command {
        case "quit", "last-window":
            if command == "last-window", TrayModel.lastWindowClosedAction(trayEnabled: settings.tray.enabled, policy: settings.tray.onLastWindowClose) != .quit {
                DesktopHost.emit(["action": settings.tray.enabled && settings.tray.onLastWindowClose == .menuBar ? "menu-only" : "hide"])
            } else {
                Task {
                    if await prepareToQuit() { DesktopHost.emit(["action": "quit"]) }
                }
            }
        case _ where command == "vm-list" || command == "vm-install" || command.hasPrefix("vm-open ") || command.hasPrefix("vm-start "):
            handleMachine(command)
        case "virtual-machines":
            NSApp.activate()
            if vmWindow == nil {
                let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 740, height: 580),
                                      styleMask: [.titled, .closable, .resizable], backing: .buffered, defer: false)
                window.title = "Virtual Machines"
                window.isReleasedWhenClosed = false
                window.contentViewController = NSHostingController(rootView: ScrollView { VirtualMachinesSection().padding(20) })
                window.center()
                vmWindow = window
            }
            vmWindow?.makeKeyAndOrderFront(nil)
        case "quick-capture": capture.show()
        case "screenshot": screenshot.start()
        case "logs":
            NSWorkspace.shared.open(directory.appendingPathComponent("logs"))
        case "export":
            Task { await exportArchive() }
        case "import":
            importer.start()
        case "updates":
            Task { await checkForUpdates(manual: true) }
        case "companion" where stack != nil:
            NSApp.activate()
            let window = toolsWindow ?? NSWindow(
                contentRect: NSRect(x: 0, y: 0, width: 510, height: 600),
                styleMask: [.titled, .closable, .resizable], backing: .buffered, defer: false)
            window.title = "iPhone Companion"
            window.isReleasedWhenClosed = false
            window.contentViewController = NSHostingController(rootView: SettingsCompanionPane(services: self))
            if toolsWindow == nil { window.center() }
            toolsWindow = window
            window.makeKeyAndOrderFront(nil)
        default: break
        }
    }

    func hasActiveRuns() async -> Bool {
        guard let client, let data = try? await client.request("GET", "/api/v1/runs?state=live&include_chat=true"),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else { return true }
        return !((object["runs"] as? [Any]) ?? []).isEmpty
    }

    func maintenance() async {
        let exp = settings.backups.export
        let state = AppStateFile.read(dataDirectory: directory)
        let now = Date().timeIntervalSince1970 * 1000
        if exp.enabled, !exp.folder.isEmpty, !exporting, let client,
           Backups.isExportDue(lastAt: AppStateFile.millis(state, "lastExportAt"), now: now, everyHours: exp.everyHours) {
            exporting = true
            defer {
                exporting = false
                DesktopPreferences.publish(preferences, services: self)
            }
            do {
                let result = try await BackupExporter.export(client: client, folder: exp.folder, keep: exp.keep)
                rememberBackup(result, encrypted: result.path.hasSuffix(".vesper.enc"), scheduledAt: now)
            } catch {
                rememberBackupFailure(error)
            }
        }
        if settings.updates.checkEnabled, Updates.isCheckDue(lastCheckedAt: AppStateFile.millis(state, "lastUpdateCheckAt"), now: now) {
            await checkForUpdates(manual: false)
        }
    }

    func exportArchive() async {
        guard let client, !exporting else { return }
        NSApp.activate()
        exporting = true
        DesktopPreferences.publish(preferences, services: self)
        defer {
            exporting = false
            DesktopPreferences.publish(preferences, services: self)
        }
        do {
            let encrypted = try await BackupEncryptionAPI.status(client: client).enabled
            let panel = NSSavePanel()
            panel.nameFieldStringValue = Backups.exportFileName(Date(), encrypted: encrypted)
            guard panel.runModal() == .OK, let url = panel.url else { return }
            let result = try await BackupExporter.exportToFile(client: client, destination: url)
            rememberBackup(result.url, encrypted: result.encrypted)
            NSWorkspace.shared.activateFileViewerSelecting([result.url])
        } catch {
            rememberBackupFailure(error)
            ImportBackupFlow.alert("Couldn’t export Vesper", error.localizedDescription)
        }
    }

    func checkForUpdates(manual: Bool) async {
        guard !updateInProgress else { return }
        updateInProgress = true
        DesktopPreferences.publish(preferences, services: self)
        defer {
            updateInProgress = false
            updateBytes = nil
            updateStage = ""
            DesktopPreferences.publish(preferences, services: self)
        }
        let current = Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "dev"
        let dmgAssetName = UpdateInstaller.preferredDmgAssetName()
        do {
            let info = try await UpdateCheck.fetch(feedURL: settings.updates.feedUrl, currentVersion: current, dmgAssetName: dmgAssetName)
            let state = AppStateFile.read(dataDirectory: directory)
            AppStateFile.update(dataDirectory: directory) { $0["lastUpdateCheckAt"] = Date().timeIntervalSince1970 * 1000 }
            availableUpdate = info
            guard let info else {
                if manual { ImportBackupFlow.alert("You’re up to date", "Vesper \(current)") }
                return
            }
            guard manual || state["lastNotifiedUpdateVersion"] as? String != info.version else { return }
            AppStateFile.update(dataDirectory: directory) { $0["lastNotifiedUpdateVersion"] = info.version }
            let team = UpdateInstaller.currentBundleTeamIdentifier()
            let install = Updates.canInstallInPlace(runningTeamID: team, bundlePath: Bundle.main.bundlePath, update: info)
            NSApp.activate()
            let prompt = NSAlert()
            prompt.messageText = "Vesper \(info.version) is available"
            prompt.addButton(withTitle: install ? "Install and restart" : "View release")
            prompt.addButton(withTitle: "Later")
            guard prompt.runModal() == .alertFirstButtonReturn else { return }
            guard install, let team else {
                if let url = URL(string: info.url), url.scheme == "https" { NSWorkspace.shared.open(url) }
                return
            }
            let staged = try await UpdateInstaller.downloadAndStage(
                update: info, runningTeamID: team, dmgAssetName: dmgAssetName,
                onProgress: { [weak self] stage in
                    guard let self else { return }
                    self.updateStage = stage
                    self.updateBytes = nil
                    DesktopPreferences.publish(self.preferences, services: self)
                },
                onDownload: { [weak self] received, total in
                    guard let self, self.updateInProgress, self.updateStage.hasPrefix("Downloading") else { return }
                    self.updateBytes = (received, total)
                    DesktopPreferences.publish(self.preferences, services: self)
                }
            )
            guard await prepareToQuit() else { return }
            try UpdateInstaller.installAndRelaunch(staged)
        } catch {
            if manual { ImportBackupFlow.alert("Update failed", error.localizedDescription) }
        }
    }
}
