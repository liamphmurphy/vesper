import SwiftUI
import VesperCore

struct SettingsLocalModelsPane: View {
    let aux: AuxWindows

    @State private var bridge = AppleFoundationBridge.shared
    @State private var showAddSheet = false
    @State private var busy = false
    @State private var probingProviderID: String?
    @State private var updatingLockID: String?
    @State private var statusMessage: String?
    @State private var errorMessage: String?

    private var store: QueryStore? { aux.store }

    var body: some View {
        let statusEntry = store?.entry(LocalModelsAPI.getStatus())
        let locksEntry = store?.entry(LocalModelsAPI.getPrivacyLocks())
        let spacesEntry = store?.entry(API.listChatSpaces())
        let personasEntry = store?.entry(API.listPersonas())

        let status = statusEntry?.data
        let providers = status?.providers ?? []
        let locks = locksEntry?.data
        let spaces = spacesEntry?.data?.spaces ?? []
        let personas = personasEntry?.data?.personas ?? []

        let lockedSpaceIDs = Set((locks?.spaces ?? []).filter(\.localOnly).map(\.id))
        let lockedPersonaIDs = Set((locks?.personas ?? []).filter(\.localOnly).map(\.id))
        let hasAppleFoundationProvider = providers.contains {
            $0.kind == LocalModelProviderKind.appleFoundation.rawValue
        }

        SettingsScrollContainer {
            SettingsPaneHeader(
                "Local & Offline Models",
                subtitle: "Run Ollama, MLX, OpenAI-compatible LAN servers, or on-device Apple Foundation Models. Lock sensitive Spaces and Personas so prompts never leave this Mac."
            ) {
                HStack(spacing: 8) {
                    Button {
                        Task { await refreshAll() }
                    } label: {
                        Label("Refresh", systemImage: "arrow.clockwise")
                    }
                    .disabled(busy)

                    Button {
                        showAddSheet = true
                    } label: {
                        Label("Add Provider", systemImage: "plus")
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(busy)
                }
            }

            if let errorMessage {
                SettingsBanner(tone: .blocked, title: "Local models error", message: errorMessage)
            }
            if let statusMessage {
                SettingsBanner(tone: .done, title: statusMessage)
            }

            if let status {
                SettingsBanner(
                    tone: status.hasHealthyProvider ? .done : .neutral,
                    title: "Local runtime status",
                    message: LocalModelsLogic.summaryLine(status: status)
                )
            }

            // MARK: - Apple Foundation Models On-Device Bridge

            SettingsCard(
                "Apple Intelligence (FoundationModels)",
                subtitle: "On-device loopback OpenAI bridge on 127.0.0.1:\(bridge.port) backed by macOS 26 SystemLanguageModel."
            ) {
                HStack(spacing: 8) {
                    SettingsBadge(
                        label: bridge.isAvailableOnDevice ? "Available on this Mac" : "Unavailable",
                        tone: bridge.isAvailableOnDevice ? .done : .human
                    )
                    SettingsBadge(
                        label: bridge.isRunning ? "Bridge Running" : "Bridge Stopped",
                        tone: bridge.isRunning ? .done : .neutral
                    )
                }
            } content: {
                VStack(alignment: .leading, spacing: 10) {
                    LabeledContent("Loopback Endpoint") {
                        HStack(spacing: 6) {
                            Text(bridge.baseURL)
                                .font(.caption.monospaced())
                                .foregroundStyle(.secondary)
                                .textSelection(.enabled)
                            Button {
                                SettingsFilePanels.copyToPasteboard(bridge.baseURL)
                                statusMessage = "Copied \(bridge.baseURL) to clipboard."
                            } label: {
                                Image(systemName: "doc.on.doc")
                            }
                            .buttonStyle(.borderless)
                            .help("Copy loopback URL")
                        }
                    }

                    if let reason = bridge.availabilityReason, !bridge.isAvailableOnDevice {
                        Text(reason)
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }

                    if let bridgeError = bridge.lastError, !bridgeError.isEmpty {
                        Text(bridgeError)
                            .font(.caption)
                            .foregroundStyle(.red)
                    }

                    HStack(spacing: 10) {
                        Button(bridge.isRunning ? "Stop Loopback Bridge" : "Start Loopback Bridge") {
                            if bridge.isRunning {
                                bridge.stop()
                                statusMessage = "Stopped Apple Foundation Models loopback bridge."
                            } else {
                                bridge.start()
                                statusMessage = "Started Apple Foundation Models loopback bridge on \(bridge.baseURL)."
                            }
                        }

                        Button("Register Apple Foundation Models Provider") {
                            Task { await registerAppleFoundationProvider() }
                        }
                        .buttonStyle(.borderedProminent)
                        .disabled(busy || hasAppleFoundationProvider)

                        if hasAppleFoundationProvider {
                            Text("Already registered")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                    }
                }
            }

            // MARK: - Configured Local Providers

            if statusEntry?.hasData == true {
                if providers.isEmpty {
                    SettingsCard(
                        "Configured Local Providers",
                        subtitle: "Connect Ollama, MLX Server, LM Studio, or any OpenAI-compatible local runtime."
                    ) {
                        Text("No local model providers configured yet. Add Ollama, MLX, LM Studio, or register the on-device Apple Foundation Models bridge above.")
                            .font(.callout)
                            .foregroundStyle(.secondary)
                        Button("+ Add Provider") {
                            showAddSheet = true
                        }
                        .buttonStyle(.borderedProminent)
                    }
                } else {
                    ForEach(providers) { provider in
                        LocalModelProviderCard(
                            provider: provider,
                            isProbing: probingProviderID == provider.id,
                            busy: busy,
                            onProbe: { Task { await probeProvider(provider) } },
                            onDelete: { Task { await deleteProvider(provider) } },
                            onPatch: { body, message in
                                Task { await patchProvider(provider, body: body, successMessage: message) }
                            }
                        )
                    }
                }
            } else if statusEntry?.isFetching == true {
                SettingsCard {
                    ProgressView("Loading local model providers…")
                }
            } else {
                SettingsUnavailableCard(title: "Couldn't load local model providers", error: statusEntry?.error) {
                    Task { await store?.refetch(LocalModelsAPI.getStatus()) }
                }
            }

            // MARK: - Local-Only Privacy Locks

            SettingsCard(
                "Local-Only Privacy Locks",
                subtitle: "Fail-closed privacy enforcement. Locked Spaces and Personas refuse cloud harnesses so prompts and attachments never leave this Mac."
            ) {
                if locksEntry?.error != nil && locks == nil {
                    SettingsUnavailableCard(title: "Couldn't load privacy locks", error: locksEntry?.error) {
                        Task { await store?.refetch(LocalModelsAPI.getPrivacyLocks()) }
                    }
                } else {
                    VStack(alignment: .leading, spacing: 14) {
                        VStack(alignment: .leading, spacing: 8) {
                            Text("Spaces")
                                .font(.subheadline.weight(.semibold))
                            if spaces.isEmpty {
                                Text("No spaces found.")
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            } else {
                                ForEach(spaces, id: \.id) { space in
                                    let isLocked = lockedSpaceIDs.contains(space.id)
                                    Toggle(isOn: Binding(
                                        get: { isLocked },
                                        set: { newValue in
                                            Task {
                                                await toggleSpaceLocalOnly(
                                                    spaceId: space.id,
                                                    name: space.name,
                                                    localOnly: newValue
                                                )
                                            }
                                        }
                                    )) {
                                        HStack(spacing: 8) {
                                            VStack(alignment: .leading, spacing: 1) {
                                                Text(space.name)
                                                    .font(.callout.weight(.medium))
                                                Text("Local Only (never leaves this Mac)")
                                                    .font(.caption)
                                                    .foregroundStyle(.secondary)
                                            }
                                            Spacer()
                                            if isLocked {
                                                SettingsBadge(label: "Local Only", tone: .done)
                                            }
                                        }
                                    }
                                    .disabled(updatingLockID == "space:\(space.id)")
                                }
                            }
                        }

                        Divider()

                        VStack(alignment: .leading, spacing: 8) {
                            Text("Personas")
                                .font(.subheadline.weight(.semibold))
                            if personas.isEmpty {
                                Text("No personas found.")
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            } else {
                                ForEach(personas, id: \.id) { persona in
                                    let isLocked = lockedPersonaIDs.contains(persona.id)
                                    Toggle(isOn: Binding(
                                        get: { isLocked },
                                        set: { newValue in
                                            Task {
                                                await togglePersonaLocalOnly(
                                                    personaId: persona.id,
                                                    name: persona.name,
                                                    localOnly: newValue
                                                )
                                            }
                                        }
                                    )) {
                                        HStack(spacing: 8) {
                                            VStack(alignment: .leading, spacing: 1) {
                                                Text(persona.name)
                                                    .font(.callout.weight(.medium))
                                                Text("Local Only (never leaves this Mac)")
                                                    .font(.caption)
                                                    .foregroundStyle(.secondary)
                                            }
                                            Spacer()
                                            if isLocked {
                                                SettingsBadge(label: "Local Only", tone: .done)
                                            }
                                        }
                                    }
                                    .disabled(updatingLockID == "persona:\(persona.id)")
                                }
                            }
                        }
                    }
                }
            }
        }
        .onAppear {
            bridge.refreshAvailability()
        }
        .sheet(isPresented: $showAddSheet) {
            AddLocalModelProviderSheet(
                bridgeBaseURL: bridge.baseURL,
                onCreate: { body in
                    await createProvider(body)
                }
            )
        }
    }

    // MARK: - Actions

    private func refreshAll() async {
        guard let store else { return }
        busy = true
        errorMessage = nil
        defer { busy = false }
        bridge.refreshAvailability()
        _ = await store.refetch(LocalModelsAPI.getStatus())
        _ = await store.refetch(LocalModelsAPI.getPrivacyLocks())
        _ = await store.refetch(API.listChatSpaces())
        _ = await store.refetch(API.listPersonas())
    }

    private func registerAppleFoundationProvider() async {
        if !bridge.isRunning && bridge.isAvailableOnDevice {
            _ = await bridge.startAndWait()
        }
        let body = CreateLocalModelProviderBody(
            name: "Apple Foundation Models",
            kind: .appleFoundation,
            baseURL: bridge.baseURL,
            defaultModel: AppleFoundationBridge.defaultModelID,
            fastModel: AppleFoundationBridge.defaultModelID,
            deepModel: "",
            enabled: true,
            autoFallback: true,
            backgroundTasksLocal: true
        )
        _ = await createProvider(body)
    }

    @discardableResult
    private func createProvider(_ body: CreateLocalModelProviderBody) async -> Bool {
        guard let store else { return false }
        busy = true
        errorMessage = nil
        statusMessage = nil
        defer { busy = false }
        do {
            let res = try await store.mutate(
                LocalModelsAPI.createProvider(body),
                invalidating: LocalModelsAPI.invalidation
            )
            statusMessage = "Added local provider \"\(res.provider.name)\"."
            // Best-effort probe so discovered models populate immediately when the server is reachable.
            do {
                _ = try await store.mutate(
                    LocalModelsAPI.probeProvider(id: res.provider.id),
                    invalidating: LocalModelsAPI.invalidation
                )
            } catch {
                vlog("local-models: initial probe failed for provider \(res.provider.id): \(error)")
                statusMessage = "Added \"\(res.provider.name)\", but couldn\u{2019}t probe models yet: \(settingsErrorText(error))"
            }
            return true
        } catch {
            errorMessage = settingsErrorText(error)
            return false
        }
    }

    private func patchProvider(
        _ provider: LocalModelProvider,
        body: PatchLocalModelProviderBody,
        successMessage: String
    ) async {
        guard let store else { return }
        errorMessage = nil
        statusMessage = nil
        do {
            _ = try await store.mutate(
                LocalModelsAPI.patchProvider(id: provider.id, body),
                invalidating: LocalModelsAPI.invalidation
            )
            statusMessage = successMessage
        } catch {
            errorMessage = settingsErrorText(error)
        }
    }

    private func probeProvider(_ provider: LocalModelProvider) async {
        guard let store else { return }
        probingProviderID = provider.id
        errorMessage = nil
        statusMessage = nil
        defer { probingProviderID = nil }
        do {
            let res = try await store.mutate(
                LocalModelsAPI.probeProvider(id: provider.id),
                invalidating: LocalModelsAPI.invalidation
            )
            let updated = res.provider
            if updated.lastStatus.lowercased() == "ok" {
                let count = updated.discoveredModels.count
                statusMessage = "\(updated.name): connected (\(count) \(count == 1 ? "model" : "models") discovered)."
            } else {
                errorMessage = "\(updated.name): \(updated.lastError.isEmpty ? "probe failed" : updated.lastError)"
            }
        } catch {
            errorMessage = settingsErrorText(error)
        }
    }

    private func deleteProvider(_ provider: LocalModelProvider) async {
        guard let store else { return }
        let confirmed = SettingsFilePanels.confirm(
            title: "Delete \"\(provider.name)\"?",
            message: "This removes the local model provider configuration from your workspace.",
            confirmLabel: "Delete"
        )
        guard confirmed else { return }

        busy = true
        errorMessage = nil
        statusMessage = nil
        defer { busy = false }
        do {
            _ = try await store.mutate(
                LocalModelsAPI.deleteProvider(id: provider.id),
                invalidating: LocalModelsAPI.invalidation
            )
            statusMessage = "Deleted local provider \"\(provider.name)\"."
        } catch {
            errorMessage = settingsErrorText(error)
        }
    }

    private func toggleSpaceLocalOnly(spaceId: String, name: String, localOnly: Bool) async {
        guard let store else { return }
        updatingLockID = "space:\(spaceId)"
        errorMessage = nil
        statusMessage = nil
        defer { updatingLockID = nil }
        do {
            _ = try await store.mutate(
                LocalModelsAPI.setSpaceLocalOnly(spaceId: spaceId, localOnly: localOnly),
                invalidating: LocalModelsAPI.invalidation
            )
            statusMessage = localOnly
                ? "Locked space \"\(name)\" to local models only."
                : "Unlocked space \"\(name)\"."
        } catch {
            errorMessage = settingsErrorText(error)
        }
    }

    private func togglePersonaLocalOnly(personaId: String, name: String, localOnly: Bool) async {
        guard let store else { return }
        updatingLockID = "persona:\(personaId)"
        errorMessage = nil
        statusMessage = nil
        defer { updatingLockID = nil }
        do {
            _ = try await store.mutate(
                LocalModelsAPI.setPersonaLocalOnly(personaId: personaId, localOnly: localOnly),
                invalidating: LocalModelsAPI.invalidation
            )
            statusMessage = localOnly
                ? "Locked persona \"\(name)\" to local models only."
                : "Unlocked persona \"\(name)\"."
        } catch {
            errorMessage = settingsErrorText(error)
        }
    }
}

// MARK: - Provider Card

private struct LocalModelProviderCard: View {
    let provider: LocalModelProvider
    let isProbing: Bool
    let busy: Bool
    let onProbe: () -> Void
    let onDelete: () -> Void
    let onPatch: (PatchLocalModelProviderBody, String) -> Void

    private var badgeTone: SettingsBadgeTone {
        switch LocalModelsLogic.statusTone(for: provider) {
        case "done": return .done
        case "blocked": return .blocked
        default: return .neutral
        }
    }

    private var statusLabel: String {
        switch provider.lastStatus.lowercased() {
        case "ok": return "Healthy"
        case "error": return "Error"
        default: return "Unchecked"
        }
    }

    private var modelChoices: [String] {
        var seen = Set<String>()
        var result: [String] = []
        for candidate in [provider.fastModel, provider.defaultModel, provider.deepModel] + provider.discoveredModels.map(\.id) {
            let trimmed = candidate.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty, seen.insert(trimmed).inserted {
                result.append(trimmed)
            }
        }
        return result
    }

    var body: some View {
        SettingsCard(provider.name, subtitle: provider.baseURL) {
            HStack(spacing: 6) {
                SettingsBadge(label: LocalModelsLogic.kindLabel(rawKind: provider.kind), tone: .neutral)
                SettingsBadge(label: statusLabel, tone: badgeTone)
            }
        } content: {
            VStack(alignment: .leading, spacing: 12) {
                if let checked = provider.lastCheckedAt, !checked.isEmpty {
                    Text("Last checked \(SettingsDateFormatter.relative(checked))")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }

                if !provider.lastError.isEmpty {
                    Text("Last error: \(provider.lastError)")
                        .font(.caption)
                        .foregroundStyle(.red)
                        .fixedSize(horizontal: false, vertical: true)
                }

                if !provider.discoveredModels.isEmpty {
                    VStack(alignment: .leading, spacing: 6) {
                        Text("Discovered Models (\(provider.discoveredModels.count))")
                            .font(.caption.weight(.semibold))
                            .foregroundStyle(.secondary)
                        ScrollView(.horizontal, showsIndicators: false) {
                            HStack(spacing: 6) {
                                ForEach(provider.discoveredModels) { model in
                                    Text(model.id)
                                        .font(.caption.monospaced())
                                        .padding(.horizontal, 8)
                                        .padding(.vertical, 3)
                                        .background(Color.secondary.opacity(0.12), in: Capsule())
                                }
                            }
                        }
                    }
                }

                Divider()

                // Model tier pickers
                VStack(alignment: .leading, spacing: 8) {
                    modelTierPicker(
                        label: "Fast Model",
                        selection: provider.fastModel,
                        onSelect: { selected in
                            onPatch(
                                PatchLocalModelProviderBody(fastModel: selected),
                                "Updated fast model for \(provider.name)."
                            )
                        }
                    )
                    modelTierPicker(
                        label: "Default Model",
                        selection: provider.defaultModel,
                        onSelect: { selected in
                            onPatch(
                                PatchLocalModelProviderBody(defaultModel: selected),
                                "Updated default model for \(provider.name)."
                            )
                        }
                    )
                    modelTierPicker(
                        label: "Deep Model",
                        selection: provider.deepModel,
                        onSelect: { selected in
                            onPatch(
                                PatchLocalModelProviderBody(deepModel: selected),
                                "Updated deep model for \(provider.name)."
                            )
                        }
                    )
                }

                Divider()

                // Routing toggles
                Toggle("Enabled", isOn: Binding(
                    get: { provider.enabled },
                    set: { value in
                        onPatch(
                            PatchLocalModelProviderBody(enabled: value),
                            value ? "Enabled \(provider.name)." : "Disabled \(provider.name)."
                        )
                    }
                ))

                Toggle(isOn: Binding(
                    get: { provider.autoFallback },
                    set: { value in
                        onPatch(
                            PatchLocalModelProviderBody(autoFallback: value),
                            value ? "Enabled offline auto-fallback for \(provider.name)." : "Disabled offline auto-fallback for \(provider.name)."
                        )
                    }
                )) {
                    VStack(alignment: .leading, spacing: 1) {
                        Text("Offline Auto-Fallback")
                        Text("Automatically use this provider when cloud APIs are offline or unreachable.")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }

                Toggle(isOn: Binding(
                    get: { provider.backgroundTasksLocal },
                    set: { value in
                        onPatch(
                            PatchLocalModelProviderBody(backgroundTasksLocal: value),
                            value ? "Enabled local background tasks for \(provider.name)." : "Disabled local background tasks for \(provider.name)."
                        )
                    }
                )) {
                    VStack(alignment: .leading, spacing: 1) {
                        Text("Local Background Tasks")
                        Text("Run summarization, memory extraction, and background triage locally.")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }

                Divider()

                HStack(spacing: 10) {
                    Button {
                        onProbe()
                    } label: {
                        if isProbing {
                            HStack(spacing: 6) {
                                ProgressView().controlSize(.small)
                                Text("Testing…")
                            }
                        } else {
                            Label("Test / Discover Models", systemImage: "waveform.path.ecg")
                        }
                    }
                    .disabled(busy || isProbing)

                    Spacer()

                    Button(role: .destructive) {
                        onDelete()
                    } label: {
                        Label("Delete", systemImage: "trash")
                    }
                    .disabled(busy || isProbing)
                }
            }
        }
    }

    @ViewBuilder
    private func modelTierPicker(
        label: String,
        selection: String,
        onSelect: @escaping (String) -> Void
    ) -> some View {
        LabeledContent(label) {
            Picker(label, selection: Binding(
                get: { selection },
                set: { newValue in
                    guard newValue != selection else { return }
                    onSelect(newValue)
                }
            )) {
                Text("Auto (first available)").tag("")
                ForEach(modelChoices, id: \.self) { modelID in
                    Text(modelID).tag(modelID)
                }
            }
            .labelsHidden()
            .frame(maxWidth: 280)
        }
    }
}

// MARK: - Add Provider Sheet

private struct AddLocalModelProviderSheet: View {
    @Environment(\.dismiss) private var dismiss

    let bridgeBaseURL: String
    let onCreate: (CreateLocalModelProviderBody) async -> Bool

    @State private var name = "Ollama"
    @State private var kind: LocalModelProviderKind = .ollama
    @State private var baseURL = LocalModelsLogic.defaultBaseURL(for: .ollama)
    @State private var apiKey = ""
    @State private var defaultModel = ""
    @State private var fastModel = ""
    @State private var deepModel = ""
    @State private var enabled = true
    @State private var autoFallback = true
    @State private var backgroundTasksLocal = false
    @State private var submitting = false

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("Add Local Model Provider")
                .font(.title3.weight(.semibold))

            VStack(alignment: .leading, spacing: 6) {
                Text("Quick Presets")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                HStack(spacing: 8) {
                    presetButton("Ollama :11434", name: "Ollama", kind: .ollama, url: LocalModelsLogic.defaultBaseURL(for: .ollama))
                    presetButton("MLX :8080", name: "MLX Server", kind: .mlx, url: LocalModelsLogic.defaultBaseURL(for: .mlx))
                    presetButton("LM Studio :1234", name: "LM Studio", kind: .openaiCompat, url: LocalModelsLogic.defaultBaseURL(for: .openaiCompat))
                    presetButton(
                        "Apple FM :11439",
                        name: "Apple Foundation Models",
                        kind: .appleFoundation,
                        url: bridgeBaseURL,
                        defaultModel: AppleFoundationBridge.defaultModelID
                    )
                }
            }

            Form {
                TextField("Name", text: $name)
                Picker("Provider Type", selection: $kind) {
                    ForEach(LocalModelProviderKind.allCases) { item in
                        Text(item.label).tag(item)
                    }
                }
                .onChange(of: kind) { _, newKind in
                    baseURL = newKind == .appleFoundation ? bridgeBaseURL : LocalModelsLogic.defaultBaseURL(for: newKind)
                }

                TextField("Base URL", text: $baseURL)
                SecureField("API Key (optional)", text: $apiKey)
                TextField("Default Model (optional)", text: $defaultModel)
                TextField("Fast Model (optional)", text: $fastModel)
                TextField("Deep Model (optional)", text: $deepModel)

                Toggle("Enabled", isOn: $enabled)
                Toggle("Offline Auto-Fallback", isOn: $autoFallback)
                Toggle("Local Background Tasks", isOn: $backgroundTasksLocal)
            }
            .formStyle(.grouped)

            HStack {
                Spacer()
                Button("Cancel") {
                    dismiss()
                }
                .keyboardShortcut(.cancelAction)

                Button(submitting ? "Adding…" : "Add Provider") {
                    Task {
                        submitting = true
                        let trimmedKey = apiKey.trimmingCharacters(in: .whitespacesAndNewlines)
                        let body = CreateLocalModelProviderBody(
                            name: name.trimmingCharacters(in: .whitespacesAndNewlines),
                            kind: kind,
                            baseURL: baseURL.trimmingCharacters(in: .whitespacesAndNewlines),
                            apiKey: trimmedKey.isEmpty ? nil : trimmedKey,
                            defaultModel: defaultModel.trimmingCharacters(in: .whitespacesAndNewlines),
                            fastModel: fastModel.trimmingCharacters(in: .whitespacesAndNewlines),
                            deepModel: deepModel.trimmingCharacters(in: .whitespacesAndNewlines),
                            enabled: enabled,
                            autoFallback: autoFallback,
                            backgroundTasksLocal: backgroundTasksLocal
                        )
                        let ok = await onCreate(body)
                        submitting = false
                        if ok {
                            dismiss()
                        }
                    }
                }
                .buttonStyle(.borderedProminent)
                .keyboardShortcut(.defaultAction)
                .disabled(
                    submitting
                        || name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                        || baseURL.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                )
            }
        }
        .padding(20)
        .frame(width: 520)
    }

    private func presetButton(
        _ title: String,
        name: String,
        kind: LocalModelProviderKind,
        url: String,
        defaultModel: String = ""
    ) -> some View {
        Button(title) {
            self.name = name
            self.kind = kind
            self.baseURL = url
            self.defaultModel = defaultModel
        }
        .buttonStyle(.bordered)
        .controlSize(.small)
    }
}
