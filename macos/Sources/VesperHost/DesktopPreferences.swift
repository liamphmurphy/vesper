import AppKit
import ServiceManagement
import VesperCore

/// The helper exclusively owns config.json. GPUI submits partial changes, never a
/// stale whole configuration. Do not expose server profiles or credentials here.
@MainActor enum DesktopPreferences {
    static func publish(_ store: SettingsStore, services: Services?, error: String? = nil) {
        var native = store.settings.jsonObject()
        native["memoryGB"] = ProcessInfo.processInfo.physicalMemory >> 30
        if let services {
            let state = AppStateFile.read(dataDirectory: services.directory)
            func last(_ key: String) -> String {
                guard let ms = AppStateFile.millis(state, key) else { return "never" }
                return Date(timeIntervalSince1970: ms / 1000).formatted(date: .abbreviated, time: .shortened)
            }
            let version = Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "dev"
            var status: [String: Any] = [
                "version": version, "lastChecked": last("lastUpdateCheckAt"),
                "checking": services.updateInProgress, "updateStage": services.updateStage,
                "lastExport": last(state["lastBackupAt"] == nil ? "lastExportAt" : "lastBackupAt"),
                "exportFailed": state["lastExportError"] != nil,
                "failedAt": last("lastExportFailureAt"),
                "exporting": services.exporting
            ]
            if let path = state["lastExportPath"] as? String {
                status["lastExportPath"] = path
                status["lastExportEncrypted"] = state["lastExportEncrypted"]
                status["lastExportSize"] = state["lastExportSize"]
            }
            if let stack = services.stack, stack.isProcessRunning {
                status["runningSlots"] = stack.runningSlots
                status["runningMemory"] = stack.runningMemoryMb.map { $0 / 1024 }
                status["memoryPending"] = stack.runningMemoryMb != stack.runnerMemoryMbOverride
                status["certificatesPending"] = stack.runningCaFiles != stack.extraCaFilesOverride
            }
            status["available"] = services.availableUpdate?.version
            if let (received, total) = services.updateBytes, total > 0 {
                status["progress"] = min(1.0, Double(received) / Double(total))
                status["bytes"] = "\(received / 1_000_000) of \(total / 1_000_000) MB"
            }
            var runnerInfo: [String: Any] = [:]
            if let profileId = services.contributedRunnerSupervisor.activeProfileId {
                runnerInfo["profileId"] = profileId
            }
            let supervisor = services.contributedRunnerSupervisor
            runnerInfo.merge(Self.contributedRunnerStatus(supervisor.status)) { _, new in new }
            runnerInfo["runners"] = ContributedRunnerRole.allCases.compactMap { role -> [String: Any]? in
                guard let roleStatus = supervisor.roleStatuses[role] else { return nil }
                var entry = Self.contributedRunnerStatus(roleStatus)
                entry["role"] = role.rawValue
                entry["label"] = role.label
                return entry
            }
            status["contributedRunner"] = runnerInfo
            let bridge = AppleFoundationBridge.shared
            var foundation: [String: Any] = [
                "available": bridge.isAvailableOnDevice,
                "running": bridge.isRunning,
                "baseUrl": bridge.baseURL,
            ]
            if let reason = bridge.availabilityReason { foundation["reason"] = reason }
            if let err = bridge.lastError, !err.isEmpty { foundation["error"] = err }
            status["appleFoundation"] = foundation
            native["status"] = status
            native["quickActions"] = QuickActions.isInstalled(in: QuickActions.servicesDirectory())
            native["chat"] = ["suggest": ChatSuggestedPromptsPreference.readEnabled(),
                              "action": ChatSuggestedPromptsPreference.readClickAction().rawValue]
            let defaults = UserDefaults.standard
            native["home"] = ["secondary": defaults.bool(forKey: AppsHomeLogic.showSecondaryToolsDefaultsKey),
                              "pinned": Array(AppsHomeLogic.decodePinnedToolHrefs(defaults.string(forKey: AppsHomeLogic.pinnedSecondaryToolsDefaultsKey) ?? ""))]
        }
        var message: [String: Any] = ["preferences": native]
        if let error { message["preferenceError"] = error }
        DesktopHost.emit(message)
    }

    static func handle(_ line: String, store: SettingsStore, services: Services?) {
        guard let request = try? JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any] else { return }
        do {
            if let profileReq = request["profile"] as? [String: Any] {
                let dataDir = services?.directory ?? store.configURL.deletingLastPathComponent()
                MacServerProfilesController.shared.handleIPC(
                    profileReq,
                    dataDirectory: dataDir,
                    services: services
                )
                return
            }
            if let migrateReq = request["migrate"] as? [String: Any] {
                let dataDir = services?.directory ?? store.configURL.deletingLastPathComponent()
                InstanceMigrateBridge.shared.handleIPC(
                    migrateReq,
                    dataDirectory: dataDir,
                    services: services
                )
                return
            }
            if let action = request["system"] as? String, let services {
                try services.preferenceAction(action)
            }
            if let patch = request["patch"] as? [String: Any] {
                try apply(patch, store: store, services: services)
            }
            publish(store, services: services)
        } catch {
            publish(store, services: services, error: error.localizedDescription)
        }
    }

    static func apply(_ patch: [String: Any], store: SettingsStore, services: Services?) throws {
        if services != nil, let chat = patch["chat"] as? [String: Any] {
            if let enabled = chat["suggest"] as? Bool { ChatSuggestedPromptsPreference.writeEnabled(enabled) }
            if let raw = chat["action"] as? String, let action = ChatSuggestedPromptsPreference.ClickAction(rawValue: raw) {
                ChatSuggestedPromptsPreference.writeClickAction(action)
            }
            return
        }
        if services != nil, let home = patch["home"] as? [String: Any] {
            if let secondary = home["secondary"] as? Bool {
                UserDefaults.standard.set(secondary, forKey: AppsHomeLogic.showSecondaryToolsDefaultsKey)
            }
            if let pinned = home["pinned"] as? [String] {
                UserDefaults.standard.set(AppsHomeLogic.encodePinnedToolHrefs(Set(pinned)), forKey: AppsHomeLogic.pinnedSecondaryToolsDefaultsKey)
            }
            return
        }
        let before = store.settings
        let next = before.applying(patch: patch)
        let shortcutsChanged = before.quickCapture != next.quickCapture || before.screenshot != next.screenshot || before.showHide != next.showHide
        if shortcutsChanged, let services {
            let errors = services.shortcuts.apply(next)
            if let problem = errors.first(where: { $0.key != .newWisp })?.value {
                services.shortcuts.apply(before)
                throw PreferenceError(problem)
            }
        }
        do {
            try ConfigFile.save(native: next, to: store.configURL)
        } catch {
            if shortcutsChanged { services?.shortcuts.apply(before) }
            throw error
        }
        store.reload()
        guard let services else { return }
        if next.tray.enabled { services.tray.ensure() } else { services.tray.destroy() }
        services.refreshTray()
        if before.stack != next.stack { services.stack?.apply(next.stack) }
        if before.power != next.power { services.power.update() }
        if before.backups.excludeFromTimeMachine != next.backups.excludeFromTimeMachine {
            Task {
                if !(await TimeMachine.apply(dataDirectory: services.directory, exclude: next.backups.excludeFromTimeMachine)) {
                    publish(store, services: services, error: "Could not update Time Machine exclusions.")
                }
            }
        }
        if before.backups.export != next.backups.export || (!before.updates.checkEnabled && next.updates.checkEnabled) {
            Task { await services.maintenance() }
        }
        if before.login.openAtLogin != next.login.openAtLogin {
            do {
                if next.login.openAtLogin { try SMAppService.mainApp.register() }
                else { try SMAppService.mainApp.unregister() }
            } catch {
                store.update { $0.login = before.login }
                throw error
            }
        }
    }

    /// A contributed runner state as Settings reads it (`state`, plus `pid` or `error`).
    static func contributedRunnerStatus(_ status: ContributedRunnerSupervisor.Status) -> [String: Any] {
        switch status {
        case .stopped:
            ["state": "stopped"]
        case .enrolling:
            ["state": "enrolling"]
        case .starting(let pid):
            ["state": "starting", "pid": Int(pid)]
        case .running(let pid):
            ["state": "running", "pid": Int(pid)]
        case .pausedOnBattery:
            ["state": "paused_on_battery"]
        case .error(let err):
            ["state": "error", "error": err]
        }
    }
}

private struct PreferenceError: LocalizedError {
    let errorDescription: String?
    init(_ message: String) { errorDescription = message }
}

extension Services {
    /// A manual export appears in the history but never delays scheduled backups.
    func rememberBackup(_ file: URL, encrypted: Bool, scheduledAt: Double? = nil) {
        let size = try? file.resourceValues(forKeys: [.fileSizeKey]).fileSize
        AppStateFile.update(dataDirectory: directory) {
            if let scheduledAt { $0["lastExportAt"] = scheduledAt }
            $0["lastBackupAt"] = Date().timeIntervalSince1970 * 1000
            $0["lastExportPath"] = file.path
            $0["lastExportEncrypted"] = encrypted
            $0["lastExportSize"] = size.map { ByteCountFormatter.string(fromByteCount: Int64($0), countStyle: .file) }
            $0.removeValue(forKey: "lastExportError")
            $0.removeValue(forKey: "lastExportFailureAt")
        }
    }

    func rememberBackupFailure(_ error: Error) {
        AppStateFile.update(dataDirectory: directory) {
            $0["lastExportError"] = error.localizedDescription
            $0["lastExportFailureAt"] = Date().timeIntervalSince1970 * 1000
        }
    }

    func preferenceAction(_ action: String) throws {
        switch action {
        case "review-restart":
            guard let stack else { throw PreferenceError("The local stack is unavailable.") }
            let count = liveRuns.filter(RunLogic.isActive).count
            let prompt = NSAlert()
            prompt.alertStyle = .warning
            prompt.messageText = "Restart the local stack?"
            prompt.informativeText = "Active runs: \(count). Restarting can interrupt local runs and temporarily disconnect this Mac."
            prompt.addButton(withTitle: "Restart")
            prompt.addButton(withTitle: "Cancel")
            NSApp.activate()
            if prompt.runModal() == .alertFirstButtonReturn {
                Task { await stack.restart() }
            }
        case "release-notes":
            if let release = availableUpdate, let url = URL(string: release.url), url.scheme == "https" {
                NSWorkspace.shared.open(url)
            }
        case "reveal-export":
            guard let path = AppStateFile.read(dataDirectory: directory)["lastExportPath"] as? String,
                  FileManager.default.fileExists(atPath: path) else {
                throw PreferenceError("The last export is unavailable. Check the backup drive.")
            }
            NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: path)])
        case "test-notification":
            notifications.notice(title: "Vesper", body: "Your desktop notifications are working.", target: .href("/settings/notifications"), silent: !settings.notifications.sound)
        case "test-touch":
            Task {
                let success = await TouchID.authenticate(reason: "Test Touch ID for Vesper")
                ImportBackupFlow.alert("Touch ID", success ? "Touch ID worked." : "Touch ID was unavailable or cancelled.")
            }
        case "apple-foundation-toggle":
            let bridge = AppleFoundationBridge.shared
            if bridge.isRunning {
                bridge.stop()
            } else {
                bridge.start()
            }
        case "services":
            let directory = QuickActions.servicesDirectory()
            if QuickActions.isInstalled(in: directory) { QuickActions.uninstall(from: directory) }
            else if let bundle = shSetServicesAppBundlePath(executablePath: Bundle.main.executablePath ?? "") {
                try QuickActions.install(appPath: bundle, into: directory)
            } else { throw PreferenceError("Quick Actions require the packaged Vesper app.") }
        case "keys":
            NSWorkspace.shared.open(URL(string: "x-apple.systempreferences:com.apple.preference.keyboard?Shortcuts")!)
        case "folder", "certificates":
            NSApp.activate()
            let panel = NSOpenPanel()
            panel.canChooseDirectories = action == "folder"
            panel.canChooseFiles = action != "folder"
            panel.allowsMultipleSelection = panel.canChooseFiles
            guard panel.runModal() == .OK, let url = panel.url else { return }
            if action == "folder" {
                try DesktopPreferences.apply(["backups": ["export": ["folder": url.path]]], store: preferences, services: self)
            } else {
                for file in panel.urls {
                    if let problem = ExtraCACertificate.validateFile(at: file) { throw PreferenceError(problem) }
                }
                let paths = settings.stack.extraCaFiles + panel.urls.map(\.path)
                try DesktopPreferences.apply(["stack": ["extraCaFiles": paths]], store: preferences, services: self)
            }
        case "export-now":
            let exp = settings.backups.export
            guard let client, !exporting, !exp.folder.isEmpty else { throw PreferenceError("Choose an export folder first.") }
            exporting = true
            Task {
                defer {
                    exporting = false
                    DesktopPreferences.publish(preferences, services: self)
                }
                do {
                    let result = try await BackupExporter.export(client: client, folder: exp.folder, keep: exp.keep)
                    rememberBackup(result, encrypted: result.path.hasSuffix(".vesper.enc"),
                                   scheduledAt: Date().timeIntervalSince1970 * 1000)
                    NSWorkspace.shared.activateFileViewerSelecting([result])
                } catch {
                    rememberBackupFailure(error)
                    ImportBackupFlow.alert("Export failed", error.localizedDescription)
                }
            }
        default: break
        }
    }
}
