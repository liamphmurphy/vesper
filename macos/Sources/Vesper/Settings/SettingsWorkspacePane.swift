import SwiftUI
import VesperCore

struct SettingsWorkspacePane: View {
    let aux: AuxWindows
    @Bindable var navigation: SettingsNavigation

    private var store: QueryStore? { aux.store }

    var body: some View {
        let bootEntry = store?.entry(API.getBootstrap())
        let secretsEntry = store?.entry(API.listSecrets())
        let modelsEntry = store?.entry(API.listChatModels())
        let runnerEntry = store?.entry(API.getRunnerStatus())
        let spacesEntry = store?.entry(API.listChatSpaces())

        ScrollViewReader { proxy in
            SettingsScrollContainer {
                SettingsPaneHeader(
                    "Workspace",
                    subtitle: "Shared by every space. Secret encryption and workspace defaults live here."
                ) {
                    Button("Run setup again") {
                        aux.openInMainWindow("/chat?new&setup")
                    }
                }

                if let boot = bootEntry?.data {
                    SettingsCard("Workspace info") {
                        Grid(alignment: .leading, horizontalSpacing: 14, verticalSpacing: 8) {
                            GridRow {
                                Text("Name").foregroundStyle(.secondary).frame(width: 120, alignment: .trailing)
                                Text(boot.workspace.name).font(.body.weight(.medium))
                            }
                            GridRow {
                                Text("Slug").foregroundStyle(.secondary).frame(width: 120, alignment: .trailing)
                                Text(boot.workspace.slug).font(.callout.monospaced())
                            }
                            GridRow {
                                Text("Secret encryption").foregroundStyle(.secondary).frame(width: 120, alignment: .trailing)
                                if let secrets = secretsEntry?.data {
                                    SettingsBadge(
                                        label: secrets.keyConfigured ? "SECRETS_KEY configured" : "SECRETS_KEY missing",
                                        tone: secrets.keyConfigured ? .done : .blocked
                                    )
                                } else {
                                    Text("Checking…").foregroundStyle(.secondary)
                                }
                            }
                        }
                    }

                    let configuredRollover = runnerEntry?.data != nil
                        ? runnerEntry?.data?.defaultAutoRolloverTokens?.value
                        : boot.workspace.defaultAutoRolloverTokens?.value
                    let effectiveRollover = runnerEntry?.data != nil
                        ? runnerEntry?.data?.effectiveDefaultAutoRolloverTokens
                        : boot.workspace.effectiveDefaultAutoRolloverTokens
                    SettingsChatAutoCompactionCard(
                        store: store,
                        configuredTokens: configuredRollover,
                        effectiveTokens: effectiveRollover
                    )
                    .id("compaction")

                    let activeProjects = boot.projects.filter { !$0.archived }
                    let reposCount = activeProjects.filter { $0.repoUrl?.isEmpty == false }.count
                    let firstWorkSpaceId = activeProjects.first?.spaceId ?? spacesEntry?.data?.spaces.first(where: { $0.work != nil && !($0.work?.archived ?? true) })?.id
                    let harnessSecretSet = (secretsEntry?.data?.secrets ?? []).contains { $0.name.hasPrefix("harness:") && $0.project == nil }
                    let steps = WorkspaceSetupHelpers.checklist(
                        reposCount: reposCount,
                        firstWorkSpaceId: firstWorkSpaceId,
                        harnessSecretSet: harnessSecretSet,
                        harnessModels: modelsEntry?.data ?? [],
                        runner: runnerEntry?.data
                    )

                    SettingsCard("Setup checklist", subtitle: "Everything needed before running coding chats or building branches.") {
                        ForEach(steps) { step in
                            HStack(alignment: .top, spacing: 10) {
                                Image(systemName: step.done ? "checkmark.circle.fill" : "circle")
                                    .foregroundStyle(step.done ? .green : .secondary)
                                    .padding(.top, 2)
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(step.label).font(.callout.weight(.medium))
                                    Text(step.detail).font(.caption).foregroundStyle(.secondary)
                                }
                                Spacer()
                                Button(step.linkLabel) {
                                    if let dest = SettingsRouteResolver.resolve(step.href) {
                                        navigation.apply(dest)
                                    } else {
                                        aux.openInMainWindow(step.href)
                                    }
                                }
                            }
                            Divider()
                        }
                    }
                } else if bootEntry?.isFetching == true {
                    SettingsCard { ProgressView("Loading workspace…") }
                } else {
                    SettingsUnavailableCard(title: "Couldn't load workspace", error: bootEntry?.error) {
                        Task { await store?.refetch(API.getBootstrap()) }
                    }
                }

                SettingsMediaProvidersSection(aux: aux)
                    .id("media")
            }
            .onAppear {
                if let anchor = navigation.anchor, anchor == "images" || anchor == "media" {
                    proxy.scrollTo(anchor, anchor: .top)
                }
            }
            .onChange(of: navigation.anchor) { _, next in
                if let next, next == "images" || next == "media" {
                    withAnimation { proxy.scrollTo(next, anchor: .top) }
                }
            }
        }
        .task {
            store?.load(API.getBootstrap())
            store?.load(API.listSecrets())
            store?.load(API.listChatModels())
            store?.load(API.getRunnerStatus())
            store?.load(API.listChatSpaces())
            store?.load(API.getImageEngine())
            store?.load(API.listMediaProviders())
        }
    }
}

private struct SettingsChatAutoCompactionCard: View {
    let store: QueryStore?
    let configuredTokens: Int?
    let effectiveTokens: Int?

    @State private var sliderTokens = Double(ChatContextMeterLogic.defaultAutoRolloverTokens)
    @State private var isDraggingSlider = false
    @State private var saving = false
    @State private var statusMessage: String?
    @State private var errorMessage: String?

    var body: some View {
        SettingsCard(
            "Chat auto-compaction",
            subtitle: "Default context token cap before chats automatically compact onto a fresh window. Individual chats can still override this from their context meter."
        ) {
            VStack(alignment: .leading, spacing: 10) {
                HStack {
                    Text("Default threshold")
                        .font(.callout.weight(.medium))
                    Spacer()
                    Text(readoutText)
                        .font(.callout.weight(.semibold).monospaced())
                        .monospacedDigit()
                        .foregroundStyle(isDraggingSlider || (configuredTokens ?? 0) > 0 ? Color.accentColor : .secondary)
                }

                VStack(spacing: 3) {
                    Slider(
                        value: $sliderTokens,
                        in: Double(ChatContextMeterLogic.minAutoRolloverTokens)...Double(ChatContextMeterLogic.maxAutoRolloverTokens),
                        step: Double(ChatContextMeterLogic.sliderStepTokens)
                    ) { editing in
                        isDraggingSlider = editing
                        if !editing {
                            let target = ChatContextMeterLogic.clampedSliderTokens(Int(sliderTokens))
                            sliderTokens = Double(target)
                            if configuredTokens != target {
                                saveThreshold(target)
                            }
                        }
                    }
                    .controlSize(.small)
                    .disabled(saving)

                    HStack {
                        Text(ChatContextMeterLogic.formatTokens(ChatContextMeterLogic.minAutoRolloverTokens))
                        Spacer()
                        Text(ChatContextMeterLogic.formatTokens(ChatContextMeterLogic.maxAutoRolloverTokens))
                    }
                    .font(.caption2.monospaced())
                    .foregroundStyle(.tertiary)
                }

                HStack(spacing: 6) {
                    ForEach(ChatContextMeterLogic.tokenPresets) { preset in
                        let active = isDraggingSlider
                            ? ChatContextMeterLogic.clampedSliderTokens(Int(sliderTokens)) == preset.value
                            : configuredTokens == preset.value
                        presetChip(label: preset.label, active: active) {
                            if let value = preset.value {
                                sliderTokens = Double(ChatContextMeterLogic.clampedSliderTokens(value))
                            }
                            saveThreshold(preset.value)
                        }
                    }
                }

                HStack(spacing: 6) {
                    presetChip(
                        label: serverDefaultButtonLabel,
                        active: !isDraggingSlider && configuredTokens == nil
                    ) {
                        sliderTokens = Double(ChatContextMeterLogic.initialSliderTokens(autoRolloverTokens: nil, effectiveLimit: effectiveTokens))
                        saveThreshold(nil)
                    }
                    presetChip(
                        label: "Off",
                        active: !isDraggingSlider && configuredTokens == 0
                    ) {
                        saveThreshold(0)
                    }
                }

                if let errorMessage {
                    SettingsBanner(tone: .blocked, title: "Couldn't save default threshold", message: errorMessage)
                } else if let statusMessage {
                    Text(statusMessage)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
            .onAppear { syncSlider() }
            .onChange(of: configuredTokens) { _, _ in syncSlider() }
            .onChange(of: effectiveTokens) { _, _ in syncSlider() }
        }
    }

    private var serverDefaultButtonLabel: String {
        if configuredTokens == nil, let effectiveTokens {
            return effectiveTokens == 0
                ? "Server default (Off)"
                : "Server default (\(ChatContextMeterLogic.formatTokens(effectiveTokens)))"
        }
        return "Server default"
    }

    private var readoutText: String {
        if isDraggingSlider {
            return ChatContextMeterLogic.formatTokens(ChatContextMeterLogic.clampedSliderTokens(Int(sliderTokens)))
        }
        if let configuredTokens {
            return configuredTokens == 0 ? "Off" : ChatContextMeterLogic.formatTokens(configuredTokens)
        }
        let eff = effectiveTokens ?? ChatContextMeterLogic.defaultAutoRolloverTokens
        return eff == 0 ? "Server default (Off)" : "Server default (\(ChatContextMeterLogic.formatTokens(eff)))"
    }

    private func presetChip(label: String, active: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Text(label)
                .font(.caption.weight(active ? .semibold : .medium))
                .foregroundStyle(active ? Color.accentColor : .secondary)
                .frame(maxWidth: .infinity)
                .padding(.vertical, 5)
                .background(
                    active ? Color.accentColor.opacity(0.12) : Color(nsColor: .controlBackgroundColor),
                    in: RoundedRectangle(cornerRadius: 6, style: .continuous)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 6, style: .continuous)
                        .strokeBorder(active ? Color.accentColor : Color(nsColor: .separatorColor), lineWidth: 1)
                )
        }
        .buttonStyle(.plain)
        .disabled(saving)
    }

    private func syncSlider() {
        guard !isDraggingSlider else { return }
        sliderTokens = Double(
            ChatContextMeterLogic.initialSliderTokens(
                autoRolloverTokens: configuredTokens,
                effectiveLimit: effectiveTokens
            )
        )
    }

    private func saveThreshold(_ value: Int?) {
        guard let store, !saving else { return }
        saving = true
        errorMessage = nil
        statusMessage = nil
        Task {
            defer { saving = false }
            do {
                let patchValue: APINullable<Int> = value.map { .value($0) } ?? .null
                let updated = try await store.mutate(
                    API.updateRunnerSettings(body: API.RunnerSettings(defaultAutoRolloverTokens: patchValue)),
                    invalidating: QueryInvalidation(resources: ["bootstrap", "chats"])
                )
                store.setData(updated, for: API.getRunnerStatus())
                if let value {
                    statusMessage = value == 0
                        ? "Auto-compaction disabled by default."
                        : "Global default set to \(ChatContextMeterLogic.formatTokens(value)) tokens."
                } else {
                    statusMessage = "Restored server default."
                }
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }
}
