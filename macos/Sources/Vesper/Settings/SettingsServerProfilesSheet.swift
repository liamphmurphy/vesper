import AppKit
import Security
import SwiftUI
import VesperCore

// MARK: - Shared macOS Server Profile Store & Keychain Token Vault

protocol ProfileKeychainVault: Sendable {
    func read(service: String, account: String) throws -> Data?
    func write(service: String, account: String, data: Data) throws
    func delete(service: String, account: String)
}

struct SystemProfileKeychainVault: ProfileKeychainVault {
    func read(service: String, account: String) throws -> Data? {
        try SystemKeychain().read(service: service, account: account)
    }

    func write(service: String, account: String, data: Data) throws {
        try SystemKeychain().write(service: service, account: account, data: data)
    }

    func delete(service: String, account: String) {
        let dpQuery: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecUseDataProtectionKeychain as String: true,
        ]
        _ = SecItemDelete(dpQuery as CFDictionary)

        let legacyQuery: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
        _ = SecItemDelete(legacyQuery as CFDictionary)
    }
}

@MainActor
final class MacServerProfilesController {
    static let shared = MacServerProfilesController()

    static let keychainService = "com.vesper.desktop.server-profiles"
    static let legacyMigrateAccountPrefix = "server-profile-token:"

    private let keychain: any ProfileKeychainVault
    private let isScratchRunOverride: Bool?
    private var cachedStores: [String: VesperStore] = [:]
    private var scratchTokensByDir: [String: [String: String]] = [:]

    init(
        keychain: any ProfileKeychainVault = SystemProfileKeychainVault(),
        isScratchRunOverride: Bool? = nil
    ) {
        self.keychain = keychain
        self.isScratchRunOverride = isScratchRunOverride
    }

    private var isScratchRun: Bool {
        isScratchRunOverride ?? AuxWindows.isScratchRun
    }

    func store(dataDirectory: URL) -> VesperStore {
        store(dataDirectory: dataDirectory, fallbackEmbeddedURL: nil)
    }

    func store(for aux: AuxWindows) -> VesperStore {
        let baseDir = aux.app?.dataDirectory ?? StackController.defaultDataDirectory()
        return store(
            dataDirectory: baseDir,
            fallbackEmbeddedURL: aux.connection?.baseURL.absoluteString
        )
    }

    private func store(dataDirectory: URL, fallbackEmbeddedURL: String?) -> VesperStore {
        let cacheDir = dataDirectory.standardizedFileURL.appendingPathComponent("cache", isDirectory: true)
        try? FileManager.default.createDirectory(at: cacheDir, withIntermediateDirectories: true)
        let key = cacheDir.path
        if let existing = cachedStores[key] {
            existing.refreshState()
            seedEmbeddedProfileIfNeeded(in: existing, fallbackURL: fallbackEmbeddedURL)
            return existing
        }
        let created = VesperStore(storageDirectory: cacheDir, namespace: "local")
        seedEmbeddedProfileIfNeeded(in: created, fallbackURL: fallbackEmbeddedURL)
        cachedStores[key] = created
        return created
    }

    func seedEmbeddedProfileIfNeeded(in store: VesperStore, aux: AuxWindows) {
        seedEmbeddedProfileIfNeeded(in: store, fallbackURL: aux.connection?.baseURL.absoluteString)
    }

    func seedEmbeddedProfileIfNeeded(in store: VesperStore, fallbackURL: String?) {
        let candidate = fallbackURL ?? "http://127.0.0.1:8000"
        let embeddedURL = crIsLoopbackUrl(rawUrl: candidate) ? candidate : "http://127.0.0.1:8000"
        if !store.profiles.contains(where: { $0.kind == .embeddedMac }) {
            let embedded = crProfileEmbeddedDefault(baseUrl: embeddedURL)
            let shouldActivate = store.activeProfile == nil
            _ = try? store.upsertProfile(embedded, setActive: shouldActivate)
        }
    }

    func saveBearerToken(_ token: String, for profileId: String, aux: AuxWindows) throws {
        let baseDir = aux.app?.dataDirectory ?? StackController.defaultDataDirectory()
        try saveBearerToken(token, for: profileId, dataDirectory: baseDir)
    }

    func saveBearerToken(_ token: String, for profileId: String, dataDirectory: URL) throws {
        guard !token.isEmpty else { return }
        if isScratchRun {
            var tokens = loadScratchTokens(dataDirectory: dataDirectory)
            tokens[profileId] = token
            persistScratchTokens(tokens, dataDirectory: dataDirectory)
            return
        }
        try keychain.write(
            service: Self.keychainService,
            account: profileId,
            data: Data(token.utf8)
        )
    }

    func loadBearerToken(for profileId: String, aux: AuxWindows) -> String? {
        let baseDir = aux.app?.dataDirectory ?? StackController.defaultDataDirectory()
        return loadBearerToken(for: profileId, dataDirectory: baseDir)
    }

    func loadBearerToken(for profileId: String, dataDirectory: URL) -> String? {
        if isScratchRun {
            return loadScratchTokens(dataDirectory: dataDirectory)[profileId]
        }
        if let data = try? keychain.read(service: Self.keychainService, account: profileId),
           let token = String(data: data, encoding: .utf8),
           !token.isEmpty
        {
            return token
        }
        // Fallback to Keychain entries written by the Instance Migration cutover wizard.
        let fallbackAccount = "\(Self.legacyMigrateAccountPrefix)\(profileId)"
        if let data = try? keychain.read(service: SecretsKeyStore.service, account: fallbackAccount),
           let token = String(data: data, encoding: .utf8),
           !token.isEmpty
        {
            return token
        }
        return nil
    }

    func deleteBearerToken(for profileId: String, aux: AuxWindows) {
        let baseDir = aux.app?.dataDirectory ?? StackController.defaultDataDirectory()
        deleteBearerToken(for: profileId, dataDirectory: baseDir)
    }

    func deleteBearerToken(for profileId: String, dataDirectory: URL) {
        if isScratchRun {
            var tokens = loadScratchTokens(dataDirectory: dataDirectory)
            tokens.removeValue(forKey: profileId)
            persistScratchTokens(tokens, dataDirectory: dataDirectory)
            return
        }
        keychain.delete(service: Self.keychainService, account: profileId)
        keychain.delete(
            service: SecretsKeyStore.service,
            account: "\(Self.legacyMigrateAccountPrefix)\(profileId)"
        )
    }

    static func resolveBootEndpointURL(for profile: ServerProfile) -> URL? {
        let candidates = crCandidateEndpointsForProfile(profile: profile, bonjourLanHosts: [])
        for candidate in candidates {
            if let url = URL(string: candidate.url),
               let scheme = url.scheme, !scheme.isEmpty,
               let host = url.host, !host.isEmpty
            {
                return url
            }
        }
        let trimmed = profile.url.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmed.isEmpty,
           let url = URL(string: trimmed),
           let scheme = url.scheme, !scheme.isEmpty,
           let host = url.host, !host.isEmpty
        {
            return url
        }
        return nil
    }

    static func inferredTransport(for url: URL) -> ServerTransportKind {
        let host = url.host?.lowercased() ?? ""
        if host == "127.0.0.1" || host == "localhost" || host == "::1" {
            return .local
        }
        if host.hasSuffix(".ts.net") || host.hasPrefix("100.") {
            return .tailscale
        }
        return .remote
    }

    private func scratchFileURL(dataDirectory: URL) -> URL {
        dataDirectory.standardizedFileURL
            .appendingPathComponent("cache", isDirectory: true)
            .appendingPathComponent("profile-tokens-scratch.json", isDirectory: false)
    }

    private func loadScratchTokens(dataDirectory: URL) -> [String: String] {
        let key = dataDirectory.standardizedFileURL.path
        if let cached = scratchTokensByDir[key] {
            return cached
        }
        let url = scratchFileURL(dataDirectory: dataDirectory)
        if let data = try? Data(contentsOf: url),
           let decoded = try? JSONDecoder().decode([String: String].self, from: data)
        {
            scratchTokensByDir[key] = decoded
            return decoded
        }
        return [:]
    }

    private func persistScratchTokens(_ tokens: [String: String], dataDirectory: URL) {
        let key = dataDirectory.standardizedFileURL.path
        scratchTokensByDir[key] = tokens
        let url = scratchFileURL(dataDirectory: dataDirectory)
        try? FileManager.default.createDirectory(
            at: url.deletingLastPathComponent(),
            withIntermediateDirectories: true
        )
        if let data = try? JSONEncoder().encode(tokens) {
            try? data.write(to: url, options: .atomic)
            try? FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: url.path)
        }
    }
}

// MARK: - Settings -> General Section

struct SettingsServerProfilesSection: View {
    let aux: AuxWindows

    @State private var showingAddSheet = false
    @State private var busyProfileId: String?
    @State private var statusMessage: String?
    @State private var errorMessage: String?

    private var vesperStore: VesperStore {
        MacServerProfilesController.shared.store(for: aux)
    }

    var body: some View {
        let profiles = vesperStore.profiles
        let active = vesperStore.activeProfile ?? profiles.first(where: { $0.kind == .embeddedMac })

        Section("Server Connection") {
            if let active {
                activeProfileSummary(active)
            }

            if profiles.count > 1 {
                ForEach(profiles) { profile in
                    savedProfileRow(profile, isActive: profile.id == active?.id)
                }
            }

            HStack(spacing: 10) {
                Button("Add Remote Server…") {
                    errorMessage = nil
                    statusMessage = nil
                    showingAddSheet = true
                }

                if let active, active.kind != .embeddedMac,
                   let embedded = profiles.first(where: { $0.kind == .embeddedMac })
                {
                    Button("Switch to Embedded Local Mac") {
                        activate(embedded)
                    }
                    .disabled(busyProfileId != nil)
                }

                Spacer()
            }

            if let statusMessage {
                Text(statusMessage)
                    .font(.callout)
                    .foregroundStyle(.secondary)
            }
            if let errorMessage {
                Text(errorMessage)
                    .font(.callout)
                    .foregroundStyle(.red)
            }
        }
        .sheet(isPresented: $showingAddSheet) {
            SettingsAddRemoteServerSheet(aux: aux, vesperStore: vesperStore) { added in
                statusMessage = "Connected profile “\(added.name)”."
                errorMessage = nil
            }
        }
    }

    @ViewBuilder
    private func activeProfileSummary(_ profile: ServerProfile) -> some View {
        let candidates = crCandidateEndpointsForProfile(profile: profile, bonjourLanHosts: [])

        VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Label(profile.name, systemImage: iconName(for: profile))
                    .font(.body.weight(.semibold))
                SettingsBadge(label: topologyLabel(for: profile), tone: profile.kind == .embeddedMac ? .neutral : .done)
                if usesTailscale(profile) {
                    SettingsBadge(label: "Tailscale", tone: .done)
                }
                Spacer()
                SettingsBadge(label: "Active", tone: .done)
            }

            if let primary = candidates.first?.url ?? (profile.url.isEmpty ? nil : profile.url) {
                Text(primary)
                    .font(.caption.monospaced())
                    .foregroundStyle(.secondary)
                    .textSelection(.enabled)
            }

            if !profile.tailscaleHosts.isEmpty {
                Text("Tailscale failover: \(profile.tailscaleHosts.joined(separator: ", "))")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }

            if profile.kind == .remoteServer {
                Divider()
                Toggle(
                    isOn: Binding(
                        get: { profile.contributeLocalRunner },
                        set: { next in
                            updateRunnerContribution(
                                profile: profile,
                                contribute: next,
                                acOnly: profile.runnerAcOnly
                            )
                        }
                    )
                ) {
                    Text("Contribute this Mac's local runner")
                    Text("Enrolls and supervises a local microVM runner connected outbound to this remote Vesper server.")
                }

                if profile.contributeLocalRunner {
                    Toggle(
                        "Pause contributed local runner on battery (AC power only)",
                        isOn: Binding(
                            get: { profile.runnerAcOnly },
                            set: { next in
                                updateRunnerContribution(
                                    profile: profile,
                                    contribute: profile.contributeLocalRunner,
                                    acOnly: next
                                )
                            }
                        )
                    )
                    if let runnerStatus = aux.app?.system.contributedRunnerSupervisor.status,
                       aux.app?.system.contributedRunnerSupervisor.activeProfileId == profile.id
                    {
                        switch runnerStatus {
                        case .pausedOnBattery:
                            Text("Paused on battery power — resumes automatically when connected to AC.")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        case .enrolling:
                            Text("Enrolling local runner with \(profile.name)…")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        case .running(let pid):
                            Text("Local runner connected (PID \(pid)).")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        case .error(let err):
                            Text(err)
                                .font(.caption)
                                .foregroundStyle(.red)
                        case .stopped:
                            EmptyView()
                        }
                    }
                }
            }
        }
        .padding(.vertical, 2)
    }

    @ViewBuilder
    private func savedProfileRow(_ profile: ServerProfile, isActive: Bool) -> some View {
        HStack(alignment: .center, spacing: 10) {
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text(profile.name)
                        .font(.callout.weight(.medium))
                    SettingsBadge(label: topologyLabel(for: profile), tone: .neutral)
                    if usesTailscale(profile) {
                        SettingsBadge(label: "Tailscale", tone: .neutral)
                    }
                    if profile.contributeLocalRunner {
                        SettingsBadge(
                            label: profile.runnerAcOnly ? "Local Runner (AC)" : "Local Runner",
                            tone: .human
                        )
                    }
                }
                let subtitle = profileEndpointSummary(profile)
                if !subtitle.isEmpty {
                    Text(subtitle)
                        .font(.caption.monospaced())
                        .foregroundStyle(.secondary)
                }
            }

            Spacer()

            if isActive {
                Text("Current")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            } else {
                Button(busyProfileId == profile.id ? "Connecting…" : "Use Profile") {
                    activate(profile)
                }
                .controlSize(.small)
                .disabled(busyProfileId != nil)
            }

            if profile.kind != .embeddedMac {
                Button("Remove", role: .destructive) {
                    remove(profile)
                }
                .controlSize(.small)
                .disabled(busyProfileId != nil)
            }
        }
    }

    private func topologyLabel(for profile: ServerProfile) -> String {
        switch profile.kind {
        case .embeddedMac:
            return "Embedded Local Mac"
        case .remoteServer:
            return "Remote Vesper Server"
        case .pairedCompanion:
            return "Paired Remote Host"
        }
    }

    private func iconName(for profile: ServerProfile) -> String {
        switch profile.kind {
        case .embeddedMac:
            return "desktopcomputer"
        case .remoteServer:
            return "network"
        case .pairedCompanion:
            return "link.icloud"
        }
    }

    private func usesTailscale(_ profile: ServerProfile) -> Bool {
        if !profile.tailscaleHosts.isEmpty { return true }
        let lower = profile.url.lowercased()
        return lower.contains(".ts.net") || lower.contains("100.")
    }

    private func profileEndpointSummary(_ profile: ServerProfile) -> String {
        if !profile.url.isEmpty {
            return profile.url
        }
        let candidates = crCandidateEndpointsForProfile(profile: profile, bonjourLanHosts: [])
        return candidates.first?.url ?? ""
    }

    private func updateRunnerContribution(profile: ServerProfile, contribute: Bool, acOnly: Bool) {
        var updated = profile
        updated.contributeLocalRunner = contribute
        updated.runnerAcOnly = acOnly
        updated.updatedAtMs = Int64((Date().timeIntervalSince1970 * 1000.0).rounded())
        do {
            try crValidateProfile(profile: updated)
            let isCurrent = vesperStore.activeProfile?.id == profile.id
            _ = try vesperStore.upsertProfile(updated, setActive: isCurrent)
            if isCurrent {
                aux.app?.updateActiveRemoteProfileMetadata(updated)
                Task { @MainActor in
                    await aux.app?.system.updateContributedRunnerSettings(profile: updated)
                }
            }
            statusMessage = contribute
                ? "Local runner contribution enabled\(acOnly ? " (AC power only)" : "")."
                : "Local runner contribution paused for \(profile.name)."
            errorMessage = nil
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    private func activate(_ profile: ServerProfile) {
        busyProfileId = profile.id
        errorMessage = nil
        statusMessage = nil
        let previousProfileId = vesperStore.activeProfile?.id ?? aux.app?.connection?.profileId

        Task { @MainActor in
            defer { busyProfileId = nil }
            do {
                if profile.kind == .embeddedMac {
                    _ = try vesperStore.selectProfile(id: profile.id)
                    if let app = aux.app {
                        await app.activateEmbeddedProfile()
                    } else if let conn = aux.connection {
                        let localClient = APIClient(baseURL: conn.baseURL, auth: conn.auth)
                        vesperStore.activateConnection(
                            client: localClient,
                            endpointURL: conn.baseURL,
                            transport: .local,
                            namespace: "local"
                        )
                    }
                    statusMessage = "Switched active profile to Embedded Local Mac."
                    return
                }

                guard let token = MacServerProfilesController.shared.loadBearerToken(for: profile.id, aux: aux),
                      !token.isEmpty
                else {
                    throw NSError(
                        domain: "VesperServerProfile",
                        code: 401,
                        userInfo: [NSLocalizedDescriptionKey: "Saved device token is missing from Keychain. Re-add this server profile."]
                    )
                }

                let candidates = crCandidateEndpointsForProfile(profile: profile, bonjourLanHosts: [])
                var connectedCandidate: ServerEndpointCandidate?
                var connectedClient: APIClient?
                for candidate in candidates {
                    guard let candidateURL = URL(string: candidate.url) else { continue }
                    let client = makeRemoteAPIClient(baseURL: candidateURL, token: token, tlsPin: profile.tlsPinSha256)
                    if (try? await client.request("GET", "/api/v1/health", timeout: 6)) != nil {
                        connectedCandidate = candidate
                        connectedClient = client
                        break
                    }
                }

                if let candidate = connectedCandidate,
                   let client = connectedClient,
                   let endpointURL = URL(string: candidate.url)
                {
                    let selected = try vesperStore.selectProfile(id: profile.id)
                    if let app = aux.app {
                        await app.activateRemoteProfile(selected, endpointURL: endpointURL, token: token)
                    }
                    vesperStore.activateConnection(
                        client: client,
                        endpointURL: endpointURL,
                        transport: candidate.transport,
                        namespace: selected.id
                    )
                    statusMessage = "Connected to \(selected.name) via \(candidate.url)."
                } else {
                    if let prev = previousProfileId, vesperStore.activeProfile?.id != prev {
                        _ = try? vesperStore.selectProfile(id: prev)
                    }
                    errorMessage = "Couldn't reach \(profile.name) on any configured endpoint; kept current server active."
                }
            } catch {
                if let prev = previousProfileId, vesperStore.activeProfile?.id != prev {
                    _ = try? vesperStore.selectProfile(id: prev)
                }
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func remove(_ profile: ServerProfile) {
        guard SettingsFilePanels.confirm(
            title: "Remove server profile “\(profile.name)”?",
            message: "Local conversations and Knowledge on the remote server remain intact.",
            confirmLabel: "Remove"
        ) else { return }
        let wasActive = vesperStore.activeProfile?.id == profile.id
            || aux.app?.activeRemoteProfile?.id == profile.id
            || aux.app?.connection?.profileId == profile.id
        do {
            _ = try vesperStore.removeProfile(id: profile.id)
            MacServerProfilesController.shared.deleteBearerToken(for: profile.id, aux: aux)
            if wasActive {
                if let embedded = vesperStore.profiles.first(where: { $0.kind == .embeddedMac }) {
                    _ = try? vesperStore.selectProfile(id: embedded.id)
                }
                Task { @MainActor in
                    await aux.app?.activateEmbeddedProfile()
                }
                statusMessage = "Removed profile “\(profile.name)” and switched back to Embedded Local Mac."
            } else {
                statusMessage = "Removed profile “\(profile.name)”."
            }
            errorMessage = nil
        } catch {
            errorMessage = error.localizedDescription
        }
    }
}

// MARK: - Add Remote Server Sheet

private struct SettingsAddRemoteServerSheet: View {
    private enum AuthModeTab: String, CaseIterable, Identifiable {
        case ownerLogin = "Owner Login"
        case browserPairing = "Browser Pairing"
        case pairingCode = "Pairing URI / Code"

        var id: String { rawValue }
    }

    let aux: AuxWindows
    let vesperStore: VesperStore
    let onAdded: (ServerProfile) -> Void

    @Environment(\.dismiss) private var dismiss

    @State private var authTab: AuthModeTab = .ownerLogin
    @State private var profileName = ""
    @State private var serverURL = ""
    @State private var ownerLogin = ""
    @State private var ownerPassword = ""
    @State private var deviceName = Host.current().localizedName ?? "Mac"
    @State private var pairingInput = ""
    @State private var tailscaleHostsRaw = ""
    @State private var contributeLocalRunner = false
    @State private var runnerAcOnly = true

    @State private var pairingSession: ApiRemotePairingSession?
    @State private var pollTask: Task<Void, Never>?
    @State private var busy = false
    @State private var errorMessage: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                VStack(alignment: .leading, spacing: 3) {
                    Text("Add Remote Vesper Server")
                        .font(.title3.weight(.semibold))
                    Text("Connect over HTTPS or Tailscale using an owner device token (vcd_) or a one-time pairing code.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                }
                Spacer()
            }
            .padding(.horizontal, 20)
            .padding(.top, 18)
            .padding(.bottom, 12)

            Divider()

            Form {
                Section("Authentication Method") {
                    Picker("Method", selection: $authTab) {
                        ForEach(AuthModeTab.allCases) { tab in
                            Text(tab.rawValue).tag(tab)
                        }
                    }
                    .pickerStyle(.segmented)
                    .labelsHidden()
                    .onChange(of: authTab) { _, _ in
                        cancelPairingPoll()
                        errorMessage = nil
                    }
                }

                Section("Server & Identity") {
                    TextField("Profile Name (optional, e.g. Studio Server)", text: $profileName)
                    if authTab != .pairingCode || !pairingInput.trimmingCharacters(in: .whitespacesAndNewlines).hasPrefix("vesper-pair://") {
                        TextField("Server URL (e.g. https://vesper.tailnet.ts.net)", text: $serverURL)
                            .font(.body.monospaced())
                    }
                    TextField("This Mac's Device Name", text: $deviceName)

                    switch authTab {
                    case .ownerLogin:
                        TextField("Owner Username / Login", text: $ownerLogin)
                        SecureField("Owner Password", text: $ownerPassword)

                    case .browserPairing:
                        browserPairingContent

                    case .pairingCode:
                        TextField("vesper-pair://v1?data=… URI or vcp_… code", text: $pairingInput)
                            .font(.body.monospaced())
                        Text("Paste a full companion pairing URI (includes TLS certificate pin & Tailscale hosts) or enter a Server URL above with a one-time vcp_ code.")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }

                Section("Tailscale Failover & Compute Runner") {
                    TextField("Tailscale fallback hosts (comma-separated, e.g. vesper.tail123.ts.net, 100.64.0.10)", text: $tailscaleHostsRaw)
                        .font(.callout.monospaced())

                    Toggle(isOn: $contributeLocalRunner) {
                        Text("Contribute this Mac's local runner (AC power only)")
                        Text("Runs local microVM turns for this remote server when plugged into AC power.")
                    }

                    if contributeLocalRunner {
                        Toggle("Pause contributed runner when on battery power", isOn: $runnerAcOnly)
                    }
                }

                if !previewCandidates.isEmpty {
                    Section("Failover Resolution Order") {
                        ForEach(Array(previewCandidates.enumerated()), id: \.offset) { idx, candidate in
                            HStack(spacing: 8) {
                                Text("\(idx + 1).")
                                    .font(.caption.monospaced())
                                    .foregroundStyle(.secondary)
                                Text(candidate.url)
                                    .font(.caption.monospaced())
                                Spacer()
                                SettingsBadge(label: transportLabel(candidate.transport), tone: .neutral)
                            }
                        }
                    }
                }

                if let errorMessage {
                    Section {
                        Text(errorMessage)
                            .font(.callout)
                            .foregroundStyle(.red)
                    }
                }
            }
            .formStyle(.grouped)

            Divider()

            HStack {
                Button("Cancel") {
                    cancelPairingPoll()
                    dismiss()
                }
                .keyboardShortcut(.cancelAction)

                Spacer()

                if authTab == .ownerLogin {
                    Button(busy ? "Signing In…" : "Sign In & Connect") {
                        Task { await connectWithOwnerLogin() }
                    }
                    .buttonStyle(.borderedProminent)
                    .keyboardShortcut(.defaultAction)
                    .disabled(busy || !canSubmitOwnerLogin)
                } else if authTab == .pairingCode {
                    Button(busy ? "Pairing…" : "Redeem & Connect") {
                        Task { await connectWithPairingInput() }
                    }
                    .buttonStyle(.borderedProminent)
                    .keyboardShortcut(.defaultAction)
                    .disabled(busy || !canSubmitPairingCode)
                }
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 14)
        }
        .frame(width: 560, height: 590)
        .onDisappear {
            cancelPairingPoll()
        }
    }

    @ViewBuilder
    private var browserPairingContent: some View {
        if let session = pairingSession {
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 10) {
                    Text("Verification Code:")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                    Text(session.code)
                        .font(.title3.monospaced().weight(.bold))
                        .textSelection(.enabled)
                    Spacer()
                    ProgressView()
                        .controlSize(.small)
                    Text("Waiting for approval…")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                HStack(spacing: 8) {
                    if let verifyURL = URL(string: session.verifyUrl) {
                        Button("Open Approval Page") {
                            aux.openExternal(verifyURL)
                        }
                        .buttonStyle(.borderedProminent)
                    }
                    Button("Copy Link") {
                        SettingsFilePanels.copyToPasteboard(session.verifyUrl)
                    }
                    Button("Restart") {
                        cancelPairingPoll()
                        pairingSession = nil
                    }
                }
            }
            .padding(.vertical, 4)
        } else {
            HStack {
                Text("Approve this Mac in your browser to mint a revocable vcd_ owner token.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                Spacer()
                Button(busy ? "Starting…" : "Start Browser Pairing") {
                    Task { await startBrowserPairing() }
                }
                .buttonStyle(.borderedProminent)
                .disabled(busy || normalizedServerURL.isEmpty)
            }
        }
    }

    private var normalizedServerURL: String {
        serverURL.trimmingCharacters(in: .whitespacesAndNewlines).trimmingCharacters(in: CharacterSet(charactersIn: "/"))
    }

    private var parsedTailscaleHosts: [String] {
        tailscaleHostsRaw
            .split(whereSeparator: { $0 == "," || $0 == "\n" || $0 == " " })
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
    }

    private var previewCandidates: [ServerEndpointCandidate] {
        let trimmedInput = pairingInput.trimmingCharacters(in: .whitespacesAndNewlines)
        if authTab == .pairingCode,
           trimmedInput.hasPrefix("vesper-pair://"),
           let parsed = try? apiParseCompanionPairingUri(uri: trimmedInput)
        {
            var ts = parsed.tailscaleHosts
            for extra in parsedTailscaleHosts where !ts.contains(extra) {
                ts.append(extra)
            }
            let preview = crProfilePairedCompanion(
                deviceId: "preview",
                deviceName: cleanDeviceName,
                hostName: resolvedProfileName(fallback: parsed.name),
                port: parsed.port,
                tlsPinSha256: parsed.certSha256,
                lanHosts: parsed.lanHosts,
                tailscaleHosts: ts,
                bonjourService: parsed.bonjourService.isEmpty ? nil : parsed.bonjourService
            )
            return crCandidateEndpointsForProfile(profile: preview, bonjourLanHosts: [])
        }

        guard !normalizedServerURL.isEmpty else { return [] }
        let preview = crProfileRemoteAuthenticated(
            id: "preview",
            name: resolvedProfileName(fallback: normalizedServerURL),
            url: normalizedServerURL,
            deviceId: "preview",
            deviceName: cleanDeviceName,
            tailscaleHosts: parsedTailscaleHosts,
            contributeLocalRunner: contributeLocalRunner,
            runnerAcOnly: runnerAcOnly
        )
        return crCandidateEndpointsForProfile(profile: preview, bonjourLanHosts: [])
    }

    private var cleanDeviceName: String {
        let trimmed = deviceName.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? "Mac" : trimmed
    }

    private var canSubmitOwnerLogin: Bool {
        !normalizedServerURL.isEmpty
            && !ownerLogin.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            && !ownerPassword.isEmpty
    }

    private var canSubmitPairingCode: Bool {
        let trimmed = pairingInput.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.hasPrefix("vesper-pair://") {
            return true
        }
        return !normalizedServerURL.isEmpty && !trimmed.isEmpty
    }

    private func resolvedProfileName(fallback: String) -> String {
        let trimmed = profileName.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmed.isEmpty { return trimmed }
        if let host = URL(string: fallback)?.host, !host.isEmpty {
            return host
        }
        return fallback.isEmpty ? "Remote Vesper Server" : fallback
    }

    private func transportLabel(_ kind: ServerTransportKind) -> String {
        switch kind {
        case .local: return "Loopback"
        case .lan: return "LAN"
        case .remote: return "HTTPS"
        case .tailscale: return "Tailscale"
        }
    }

    // MARK: - Actions

    private func connectWithOwnerLogin() async {
        guard let url = URL(string: normalizedServerURL) else {
            errorMessage = "Enter a valid http:// or https:// server URL."
            return
        }
        busy = true
        errorMessage = nil
        defer { busy = false }

        do {
            let unauthClient = APIClient(baseURL: url, auth: .bearer(""))
            let sessionCfg = ApiSessionConfig(baseUrl: normalizedServerURL, auth: nil)
            let exchanged = try await apiAuthExchangeDeviceToken(
                config: sessionCfg,
                transport: unauthClient.asRustTransport(),
                login: ownerLogin.trimmingCharacters(in: .whitespacesAndNewlines),
                password: ownerPassword,
                deviceName: cleanDeviceName,
                platform: "macos-owner",
                timeoutSecs: 15.0
            )

            let profileId = "remote-\(exchanged.deviceId.isEmpty ? UUID().uuidString.lowercased() : exchanged.deviceId)"
            var profile = crProfileRemoteAuthenticated(
                id: profileId,
                name: resolvedProfileName(fallback: normalizedServerURL),
                url: normalizedServerURL,
                deviceId: exchanged.deviceId,
                deviceName: exchanged.deviceName.isEmpty ? cleanDeviceName : exchanged.deviceName,
                tailscaleHosts: parsedTailscaleHosts,
                contributeLocalRunner: contributeLocalRunner,
                runnerAcOnly: contributeLocalRunner ? runnerAcOnly : true
            )
            profile.updatedAtMs = Int64((Date().timeIntervalSince1970 * 1000.0).rounded())

            try await finalizeAddedProfile(
                profile,
                endpointURL: url,
                token: exchanged.deviceToken,
                transport: usesTailscaleHost(normalizedServerURL) ? .tailscale : .remote
            )
            onAdded(profile)
            dismiss()
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    private func startBrowserPairing() async {
        guard let url = URL(string: normalizedServerURL) else {
            errorMessage = "Enter a valid http:// or https:// server URL."
            return
        }
        busy = true
        errorMessage = nil
        defer { busy = false }

        do {
            let unauthClient = APIClient(baseURL: url, auth: .bearer(""))
            let cfg = ApiSessionConfig(baseUrl: normalizedServerURL, auth: nil)
            let started = try await apiRemotePairingStart(
                config: cfg,
                transport: unauthClient.asRustTransport(),
                deviceName: cleanDeviceName,
                platform: "macos-owner",
                timeoutSecs: 15.0
            )
            pairingSession = started
            if let verifyURL = URL(string: started.verifyUrl) {
                aux.openExternal(verifyURL)
            }
            beginPollingBrowserPairing(session: started, baseURL: url, rawBaseURL: normalizedServerURL)
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    private func beginPollingBrowserPairing(
        session: ApiRemotePairingSession,
        baseURL: URL,
        rawBaseURL: String
    ) {
        cancelPairingPoll()
        pollTask = Task { @MainActor in
            let unauthClient = APIClient(baseURL: baseURL, auth: .bearer(""))
            let cfg = ApiSessionConfig(baseUrl: rawBaseURL, auth: nil)

            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(2))
                guard !Task.isCancelled else { return }
                do {
                    let polled = try await apiRemotePairingPoll(
                        config: cfg,
                        transport: unauthClient.asRustTransport(),
                        sessionId: session.sessionId,
                        pollToken: session.pollToken,
                        timeoutSecs: 10.0
                    )
                    switch polled.status {
                    case .pending:
                        continue
                    case .denied:
                        errorMessage = "Pairing request was denied."
                        pairingSession = nil
                        return
                    case .expired:
                        errorMessage = "Pairing code expired. Start a new browser pairing session."
                        pairingSession = nil
                        return
                    case .approved:
                        guard let token = polled.deviceToken, !token.isEmpty else {
                            errorMessage = "Pairing approved, but server returned an empty device token."
                            pairingSession = nil
                            return
                        }
                        let devId = polled.deviceId ?? UUID().uuidString.lowercased()
                        let profileId = "remote-\(devId)"
                        let fallbackName = polled.hostName ?? rawBaseURL
                        var profile = crProfileRemoteAuthenticated(
                            id: profileId,
                            name: resolvedProfileName(fallback: fallbackName),
                            url: rawBaseURL,
                            deviceId: devId,
                            deviceName: polled.deviceName ?? cleanDeviceName,
                            tailscaleHosts: parsedTailscaleHosts,
                            contributeLocalRunner: contributeLocalRunner,
                            runnerAcOnly: contributeLocalRunner ? runnerAcOnly : true
                        )
                        profile.updatedAtMs = Int64((Date().timeIntervalSince1970 * 1000.0).rounded())

                        try await finalizeAddedProfile(
                            profile,
                            endpointURL: baseURL,
                            token: token,
                            transport: usesTailscaleHost(rawBaseURL) ? .tailscale : .remote
                        )
                        onAdded(profile)
                        dismiss()
                        return
                    }
                } catch {
                    // Transient network hiccup while polling; keep waiting until expiry or cancel.
                }
            }
        }
    }

    private func connectWithPairingInput() async {
        let trimmed = pairingInput.trimmingCharacters(in: .whitespacesAndNewlines)
        busy = true
        errorMessage = nil
        defer { busy = false }

        do {
            if trimmed.hasPrefix("vesper-pair://") {
                let parsed = try apiParseCompanionPairingUri(uri: trimmed)
                var mergedTailscale = parsed.tailscaleHosts
                for host in parsedTailscaleHosts where !mergedTailscale.contains(host) {
                    mergedTailscale.append(host)
                }

                let tempPreview = crProfilePairedCompanion(
                    deviceId: "bootstrap",
                    deviceName: cleanDeviceName,
                    hostName: parsed.name.isEmpty ? "Paired Vesper Host" : parsed.name,
                    port: parsed.port,
                    tlsPinSha256: parsed.certSha256,
                    lanHosts: parsed.lanHosts,
                    tailscaleHosts: mergedTailscale,
                    bonjourService: parsed.bonjourService.isEmpty ? nil : parsed.bonjourService
                )
                let candidates = crCandidateEndpointsForProfile(profile: tempPreview, bonjourLanHosts: [])
                guard !candidates.isEmpty else {
                    throw NSError(
                        domain: "VesperServerProfile",
                        code: 400,
                        userInfo: [NSLocalizedDescriptionKey: "Pairing URI contained no reachable LAN or Tailscale hosts."]
                    )
                }

                var redeemed: ApiCompanionPairResult?
                var winningCandidate: ServerEndpointCandidate?
                var lastErr: Error?

                for candidate in candidates {
                    guard let candidateURL = URL(string: candidate.url) else { continue }
                    let client = makeRemoteAPIClient(
                        baseURL: candidateURL,
                        token: "",
                        tlsPin: parsed.certSha256.isEmpty ? nil : parsed.certSha256
                    )
                    let cfg = ApiSessionConfig(baseUrl: candidate.url, auth: nil)
                    do {
                        let res = try await apiRedeemCompanionPairingCode(
                            config: cfg,
                            transport: client.asRustTransport(),
                            code: parsed.code,
                            deviceName: cleanDeviceName,
                            platform: "macos-remote",
                            timeoutSecs: 12.0
                        )
                        redeemed = res
                        winningCandidate = candidate
                        break
                    } catch {
                        lastErr = error
                    }
                }

                guard let redeemed, let winningCandidate, let endpointURL = URL(string: winningCandidate.url) else {
                    throw lastErr ?? APIError.unreachable
                }

                var profile = crProfilePairedCompanion(
                    deviceId: redeemed.deviceId,
                    deviceName: redeemed.deviceName.isEmpty ? cleanDeviceName : redeemed.deviceName,
                    hostName: resolvedProfileName(fallback: redeemed.hostName.isEmpty ? parsed.name : redeemed.hostName),
                    port: parsed.port,
                    tlsPinSha256: parsed.certSha256,
                    lanHosts: parsed.lanHosts,
                    tailscaleHosts: mergedTailscale,
                    bonjourService: parsed.bonjourService.isEmpty ? nil : parsed.bonjourService
                )
                profile.contributeLocalRunner = contributeLocalRunner
                profile.runnerAcOnly = contributeLocalRunner ? runnerAcOnly : true
                profile.updatedAtMs = Int64((Date().timeIntervalSince1970 * 1000.0).rounded())

                try await finalizeAddedProfile(
                    profile,
                    endpointURL: endpointURL,
                    token: redeemed.deviceToken,
                    transport: winningCandidate.transport
                )
                onAdded(profile)
                dismiss()
            } else {
                guard let url = URL(string: normalizedServerURL) else {
                    errorMessage = "Enter a valid Server URL alongside your vcp_ pairing code."
                    return
                }
                let unauthClient = APIClient(baseURL: url, auth: .bearer(""))
                let cfg = ApiSessionConfig(baseUrl: normalizedServerURL, auth: nil)
                let redeemed = try await apiRedeemCompanionPairingCode(
                    config: cfg,
                    transport: unauthClient.asRustTransport(),
                    code: trimmed,
                    deviceName: cleanDeviceName,
                    platform: "macos-remote",
                    timeoutSecs: 15.0
                )

                let profileId = "remote-\(redeemed.deviceId)"
                var profile = crProfileRemoteAuthenticated(
                    id: profileId,
                    name: resolvedProfileName(fallback: redeemed.hostName.isEmpty ? normalizedServerURL : redeemed.hostName),
                    url: normalizedServerURL,
                    deviceId: redeemed.deviceId,
                    deviceName: redeemed.deviceName.isEmpty ? cleanDeviceName : redeemed.deviceName,
                    tailscaleHosts: parsedTailscaleHosts,
                    contributeLocalRunner: contributeLocalRunner,
                    runnerAcOnly: contributeLocalRunner ? runnerAcOnly : true
                )
                profile.updatedAtMs = Int64((Date().timeIntervalSince1970 * 1000.0).rounded())

                try await finalizeAddedProfile(
                    profile,
                    endpointURL: url,
                    token: redeemed.deviceToken,
                    transport: usesTailscaleHost(normalizedServerURL) ? .tailscale : .remote
                )
                onAdded(profile)
                dismiss()
            }
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    private func finalizeAddedProfile(
        _ profile: ServerProfile,
        endpointURL: URL,
        token: String,
        transport: ServerTransportKind
    ) async throws {
        try crValidateProfile(profile: profile)
        try MacServerProfilesController.shared.saveBearerToken(token, for: profile.id, aux: aux)
        _ = try vesperStore.upsertProfile(profile, setActive: true)

        let authedClient = makeRemoteAPIClient(
            baseURL: endpointURL,
            token: token,
            tlsPin: profile.tlsPinSha256
        )
        if let app = aux.app {
            await app.activateRemoteProfile(profile, endpointURL: endpointURL, token: token)
        }
        vesperStore.activateConnection(
            client: authedClient,
            endpointURL: endpointURL,
            transport: transport,
            namespace: profile.id
        )
    }

    private func cancelPairingPoll() {
        pollTask?.cancel()
        pollTask = nil
    }

    private func usesTailscaleHost(_ raw: String) -> Bool {
        let lower = raw.lowercased()
        return lower.contains(".ts.net") || lower.contains("100.")
    }
}

func makeRemoteAPIClient(baseURL: URL, token: String, tlsPin: String?) -> APIClient {
    makeRemoteAPIClient(baseURL: baseURL, auth: Connection.resolveAuth(for: token), tlsPin: tlsPin)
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
