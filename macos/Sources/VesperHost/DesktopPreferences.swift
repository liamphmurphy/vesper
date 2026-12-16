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
            let failed = state["lastExportError"] != nil ? " The most recent attempt failed." : ""
            native["status"] = [
                "update": "Installed Vesper \(version) · Last checked \(last("lastUpdateCheckAt"))",
                "export": "Last export \(last("lastExportAt")).\(failed)",
                "exporting": services.exporting
            ] as [String: Any]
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
            if let page = request["editor"] as? String {
                services?.openSettingsEditor(page, destination: request["destination"] as? String)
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
            if let problem = errors.values.first {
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
}

private struct PreferenceError: LocalizedError {
    let errorDescription: String?
    init(_ message: String) { errorDescription = message }
}

extension Services {
    func preferenceAction(_ action: String) throws {
        switch action {
        case "test-notification":
            notifications.notice(title: "Vesper", body: "Your desktop notifications are working.", target: .href("/settings/notifications"), silent: !settings.notifications.sound)
        case "test-touch":
            Task {
                let success = await TouchID.authenticate(reason: "Test Touch ID for Vesper")
                ImportBackupFlow.alert("Touch ID", success ? "Touch ID worked." : "Touch ID was unavailable or cancelled.")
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
                    AppStateFile.update(dataDirectory: directory) {
                        $0["lastExportAt"] = Date().timeIntervalSince1970 * 1000
                        $0.removeValue(forKey: "lastExportError")
                    }
                    NSWorkspace.shared.activateFileViewerSelecting([result])
                } catch {
                    AppStateFile.update(dataDirectory: directory) { $0["lastExportError"] = error.localizedDescription }
                    ImportBackupFlow.alert("Export failed", error.localizedDescription)
                }
            }
        default: break
        }
    }
}
