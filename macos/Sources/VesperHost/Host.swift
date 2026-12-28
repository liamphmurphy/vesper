import AppKit
import VesperCore

/// The signed sibling process owns the embedded stack. GPUI owns the UI and
/// keeps the input pipe open for its lifetime. EOF also covers a GPU crash.
@main @MainActor
enum DesktopHost {
    static func emit(_ message: [String: Any]) {
        guard var bytes = try? JSONSerialization.data(withJSONObject: message) else { return }
        bytes.append(10)
        try? FileHandle.standardOutput.write(contentsOf: bytes)
    }

    static func main() {
        let app = NSApplication.shared
        app.setActivationPolicy(.accessory)
        Task {
            await serve()
            exit(0)
        }
        app.run()
    }

    static func serve() async {
        func processPath(_ pid: pid_t) -> URL? {
            var path = [CChar](repeating: 0, count: 4 * Int(MAXPATHLEN))
            let count = proc_pidpath(pid, &path, UInt32(path.count))
            guard count > 0 else { return nil }
            let raw = String(decoding: path.prefix(Int(count)).map { UInt8(bitPattern: $0) }, as: UTF8.self)
            return URL(fileURLWithPath: raw).resolvingSymlinksInPath()
        }
        var output = stat()
        guard let bin = processPath(getpid())?.deletingLastPathComponent(),
              processPath(getppid())?.path == bin.appendingPathComponent("Vesper").path,
              fstat(STDOUT_FILENO, &output) == 0, output.st_mode & S_IFMT == S_IFIFO else {
            vlog("VesperHost requires the signed desktop parent and a private pipe")
            return
        }
        signal(SIGPIPE, SIG_IGN)
        let env = ProcessInfo.processInfo.environment
        let scratch = !(env["VESPER_USER_DATA_DIR"] ?? "").isEmpty
        let directory = StackController.defaultDataDirectory(environment: env)
        let config = ConfigFile.url(dataDirectory: directory)
        let settings = ConfigFile.loadNative(from: config)
        let services = scratch ? nil : Services(directory: directory)
        let preferences = services?.preferences ?? SettingsStore(dataDirectory: directory)
        DesktopPreferences.publish(preferences, services: services)
        let bridge = AppleFoundationBridge.shared
        let bonjour = services?.bonjour
        let saved = SessionStore.load(from: SessionStore.fileURL(dataDirectory: directory))
        func connect(_ url: URL, _ auth: APIAuth, _ profile: ServerProfile? = nil) {
            let plan = shSessionPlanRestore(savedTabs: saved.tabs, savedActiveIndex: Int64(saved.activeIndex),
                serverUrl: url.absoluteString, playgroundPorts: ConfigFile.loadPlaygroundPorts(from: config).map { UInt16($0) })
            var message: [String: Any] = [
                "url": url.absoluteString, "paths": plan.paths, "active": plan.activeIndex,
                "compact": settings.tabs.layout == .compact,
                "local": profile == nil && env["VESPER_DEV_BASE_URL"] == nil
            ]
            if let pin = profile?.tlsPinSha256, !pin.isEmpty { message["pin"] = pin }
            switch auth {
            case .cookie(let token): message["cookie"] = token
            case .bearer(let token): message["bearer"] = token
            }
            emit(message)
            services?.connect(url: url, auth: auth, profile: profile)
        }

        var stack: StackController?
        if let raw = env["VESPER_DEV_BASE_URL"], let url = URL(string: raw), let token = env["VESPER_DEV_SESSION_TOKEN"] {
            connect(url, token.hasPrefix("vcd_") || token.hasPrefix("vcmp_") ? .bearer(token) : .cookie(token))
        } else if !scratch, let profile = VesperStore(storageDirectory: directory.appendingPathComponent("cache", isDirectory: true), namespace: "local").activeProfile,
                  profile.kind == .remoteServer || profile.kind == .pairedCompanion {
            guard let url = endpoint(profile), let token = bearer(profile.id) else {
                emit(["error": "Unable to unlock the saved server profile."])
                return
            }
            connect(url, .bearer(token), profile)
        } else {
            let resources = bin.deletingLastPathComponent().appendingPathComponent("Resources", isDirectory: true)
            if !scratch && BundledResources.resolve(baseDir: resources) == nil {
                // Viewer-only app bundle (no embedded server/PostgreSQL): open Connect to Vesper.
                emit(["clientOnly": true])
            } else {
                var environment = env
                if !scratch {
                    environment[AppleFoundationBridgeSecurity.tokenEnvName] = bridge.authToken
                    bridge.startIfAvailable()
                    bonjour?.update(enabled: settings.stack.companionEnabled, port: settings.stack.companionPort)
                }
                let port = scratch ? Int(env["VESPER_SCRATCH_PORT"] ?? "") ?? 8080 : 8080
                let controller = StackController(dataDirectory: directory, options: StackOptions(
                    resourcesDirectory: resources, port: port, environment: environment,
                    appVersion: Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String))
                controller.apply(settings.stack)
                controller.onSessionChange = { session in
                    if let session {
                        connect(session.baseURL, .cookie(session.sessionToken))
                        if let services { DesktopPreferences.publish(preferences, services: services) }
                    } else {
                        services?.disconnect()
                        emit(["status": "Reconnecting to Vesper…"])
                    }
                }
                controller.onCrash = { _, restarting in
                    if !restarting { emit(["error": "Local server stopped. Check the server log or restart."]) }
                }
                services?.stack = controller
                stack = controller
                await controller.start()
                if controller.startError != nil { emit(["error": controller.health.title]) }
            }
        }

        // Blocking reads must never occupy the main actor during health checks.
        let commands = AsyncStream<String> { input in
            DispatchQueue.global().async {
                while let command = readLine() { input.yield(command) }
                input.finish()
            }
        }
        for await command in commands {
            if command.hasPrefix("app-notice "),
               let payload = try? JSONSerialization.jsonObject(with: Data(command.dropFirst(11).utf8)) as? [String: Any],
               let slug = payload["slug"] as? String, let title = payload["title"] as? String,
               let token = payload["token"] as? String, let id = payload["id"] as? String {
                let accepted = services?.notifications.customAppNotice(
                    slug: slug, title: title, subtitle: payload["subtitle"] as? String,
                    body: payload["body"] as? String ?? "", silent: payload["silent"] as? Bool ?? false
                ) ?? false
                emit(["action": "app-notice", "token": token, "id": id, "accepted": accepted])
            } else if command.first == "{" {
                DesktopPreferences.handle(command, store: preferences, services: services)
            } else if command == "sandbox-prep" {
                // Only forward a snapshot of the embedded stack. GPUI owns the card.
                if let prep = stack?.sandboxPrep {
                    var state: [String: Any] = [
                        "stage": String(describing: prep.stage),
                        "downloaded": prep.downloadedBytes,
                        "total": prep.totalBytes,
                    ]
                    state["fraction"] = prep.fraction
                    state["rate"] = prep.bytesPerSecond
                    state["error"] = prep.errorDetail
                    emit(["sandbox_prep": state])
                } else {
                    emit(["sandbox_prep": NSNull()])
                }
            } else if command == "restart", let stack {
                stack.apply(ConfigFile.loadNative(from: config).stack)
                await stack.restart()
                if stack.startError != nil { emit(["error": stack.health.title]) }
            } else {
                if scratch && ["quit", "last-window"].contains(command) { break }
                services?.handle(command)
            }
        }
        services?.cleanup()
        services?.disconnect()
        await services?.contributedRunnerSupervisor.stop()
        bonjour?.stop()
        bridge.stop()
        stack?.onSessionChange = nil
        await stack?.stop()
    }

    static func endpoint(_ profile: ServerProfile) -> URL? {
        let candidates = crCandidateEndpointsForProfile(profile: profile, bonjourLanHosts: []).map(\.url)
        return (candidates + [profile.url]).compactMap { URL(string: $0) }.first {
            ["http", "https"].contains($0.scheme) && $0.host != nil && $0.user == nil && $0.password == nil
        }
    }

    static func bearer(_ id: String, vault: any KeychainStore = SystemKeychain()) -> String? {
        for (service, account) in [("com.vesper.desktop.server-profiles", id), (SecretsKeyStore.service, "server-profile-token:\(id)")] {
            if let bytes = try? vault.read(service: service, account: account),
               let token = String(data: bytes, encoding: .utf8), !token.isEmpty { return token }
        }
        return nil
    }
}
