import SwiftUI
import VesperCore

enum PersonaDetailTab: String, CaseIterable, Identifiable {
    case profile = "Profile"
    case model = "Model"
    case capabilities = "Capabilities"
    case connectors = "Connectors"
    case memory = "Memory"
    var id: String { rawValue }
}

struct SettingsPersonasPane: View {
    let aux: SettingsContext
    @Bindable var navigation: SettingsNavigation

    @State private var detailTab: PersonaDetailTab
    @State private var showingNewSheet = false
    @State private var newName = ""
    @State private var newInstructions = ""
    @State private var newTone: API.PersonaTone = .neutral
    @State private var creating = false
    @State private var errorMessage: String?

    init(aux: SettingsContext, navigation: SettingsNavigation, initialTab: PersonaDetailTab = .profile) {
        self.aux = aux
        self.navigation = navigation
        _detailTab = State(initialValue: initialTab)
    }

    private var store: QueryStore? { aux.store }

    var body: some View {
        let entry = store?.entry(API.listPersonas())
        let all = PersonaUIHelpers.sortPersonas(entry?.data?.personas ?? [])
        let selected = all.first(where: { $0.id == navigation.personaId })
            ?? all.first

        VStack(spacing: 0) {
            HStack(spacing: 12) {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Personas").font(.title2.weight(.semibold))
                    Text("Custom assistants, models, tools, and capabilities.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
                Spacer(minLength: 8)

                Button("New Persona") {
                    newName = ""
                    newInstructions = ""
                    newTone = .neutral
                    showingNewSheet = true
                }
                .buttonStyle(.borderedProminent)
                .disabled(all.count >= PersonaUIHelpers.maxPersonas)
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 14)

            Divider()

            if let errorMessage {
                SettingsBanner(tone: .blocked, title: "Persona action failed", message: errorMessage)
                    .padding(16)
            }

            if entry?.hasData == true {
                HSplitView {
                    List(all, id: \.id, selection: Binding(
                        get: { selected?.id },
                        set: { navigation.personaId = $0 }
                    )) { persona in
                        HStack(spacing: 10) {
                            SettingsAvatarView(
                                avatarURL: persona.avatarUrl,
                                initials: shSetPersonaInitial(name: persona.name),
                                colorHex: persona.color,
                                size: 30
                            )
                            VStack(alignment: .leading, spacing: 2) {
                                HStack(spacing: 6) {
                                    Text(persona.name).font(.callout.weight(.medium))
                                    if persona.isDefault {
                                        SettingsBadge(label: "Default", tone: .done)
                                    }
                                }
                                Text("\(persona.chatCount) chats")
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            }
                            Spacer()
                        }
                        .tag(persona.id)
                        .padding(.vertical, 2)
                    }
                    .frame(minWidth: 180, idealWidth: 215, maxWidth: 260)

                    Group {
                        if let persona = selected {
                            PersonaDetailView(
                                aux: aux,
                                navigation: navigation,
                                persona: persona,
                                allCount: all.count,
                                detailTab: $detailTab,
                                onDeleted: {
                                    navigation.personaId = nil
                                    Task { await store?.refetch(API.listPersonas()) }
                                }
                            )
                        } else {
                            VStack(spacing: 8) {
                                Text("No personas match this filter.")
                                    .foregroundStyle(.secondary)
                            }
                            .frame(maxWidth: .infinity, maxHeight: .infinity)
                        }
                    }
                    .frame(minWidth: 0, maxWidth: .infinity, maxHeight: .infinity)
                }
                .frame(minWidth: 0, maxWidth: .infinity, maxHeight: .infinity)
            } else if entry?.isFetching == true {
                VStack {
                    ProgressView("Loading personas…")
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                SettingsUnavailableCard(title: "Couldn't load personas", error: entry?.error) {
                    Task { await store?.refetch(API.listPersonas()) }
                }
                .padding(24)
            }
        }
        .task {
            store?.load(API.listPersonas())
            store?.load(API.listChatModels())
            store?.load(API.listConnectors())
        }
        .sheet(isPresented: $showingNewSheet) {
            VStack(alignment: .leading, spacing: 14) {
                Text("New Persona").font(.title3.weight(.semibold))
                Form {
                    TextField("Name", text: $newName)
                    Picker("Tone", selection: $newTone) {
                        ForEach(PersonaUIHelpers.tones) { t in
                            Text(t.label).tag(t.value)
                        }
                    }
                    VStack(alignment: .leading, spacing: 4) {
                        Text("Custom instructions").font(.caption).foregroundStyle(.secondary)
                        TextEditor(text: $newInstructions)
                            .frame(height: 120)
                            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color(nsColor: .separatorColor)))
                    }
                }
                .formStyle(.grouped)
                HStack {
                    Spacer()
                    Button("Cancel") { showingNewSheet = false }
                    Button(creating ? "Creating…" : "Create") {
                        createPersona(existing: all)
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(creating || newName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            }
            .padding(20)
            .frame(width: 460, height: 340)
        }
    }

    private func createPersona(existing: [API.Persona]) {
        guard let store else { return }
        creating = true
        errorMessage = nil
        let trimmed = newName.trimmingCharacters(in: .whitespacesAndNewlines)
        let color = PersonaUIHelpers.unusedPreset(in: existing)
        let body = API.NewPersona(
            color: color,
            customInstructions: newInstructions.trimmingCharacters(in: .whitespacesAndNewlines),
            name: String(trimmed.prefix(PersonaUIHelpers.nameMax)),
            tone: newTone
        )
        Task {
            defer { creating = false }
            do {
                let created = try await store.mutate(API.createPersona(body: body))
                await store.refetch(API.listPersonas())
                navigation.personaId = created.id
                showingNewSheet = false
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }
}

private struct PersonaDetailView: View {
    let aux: SettingsContext
    @Bindable var navigation: SettingsNavigation
    let persona: API.Persona
    let allCount: Int
    @Binding var detailTab: PersonaDetailTab
    let onDeleted: () -> Void

    @State private var name = ""
    @State private var tone: API.PersonaTone = .neutral
    @State private var colorHex = ""
    @State private var instructions = ""
    @State private var inChatList = true
    @State private var suggestFollowups = true

    @State private var harness: String = ""
    @State private var model: String = ""
    @State private var effort: String = ""

    @State private var capCode = false
    @State private var capImages = false
    @State private var capImageEngine = ""
    @State private var capSvg = false
    @State private var capPersonas = false
    @State private var capConnectors = false
    @State private var codeMode = true
    @State private var capWorkflows = false
    @State private var repos: [String] = []
    @State private var newRepo = ""

    // MicroVM dependencies & runtime capabilities
    @State private var vmNixPolicy: API.PersonaNixPolicy = .ask
    @State private var vmDocker: API.PersonaVMCapMode = .ask
    @State private var vmUnfree: API.PersonaVMCapMode = .ask
    @State private var vmMac: API.PersonaVMCapMode = .ask
    @State private var vmPreinstalledPackages: [String] = []
    @State private var newPreinstalledPkg = ""

    // Persona-level PR Quality Gates checklist
    @State private var gatePreset: API.PRGatePreset = .off
    @State private var gatePRContract = false
    @State private var gateRequiredSectionsText = ccChatPrGateFormatRequiredSections(sections: nil)
    @State private var gateMaxTitleLength = 72
    @State private var gateCleanWorktree = false
    @State private var gateDiffBudget = false
    @State private var gateMaxChangedLines = 600
    @State private var gateMaxChangedFiles = 15
    @State private var gateDraftExempt = true
    @State private var gateTestPaired = false
    @State private var gateNoSecretsAndPatterns = false
    @State private var gateBuild = false
    @State private var gateLint = false
    @State private var gateTests = false
    @State private var gateCodegenSync = false
    @State private var gateNoUnwiredExports = false
    @State private var gateBlockAutoPush = true
    @State private var gateRequireOverride = true
    @State private var gateAutoRemediate = true
    @State private var gateMaxRemediationAttempts = PRGateConfigDisplay.defaultMaxRemediationAttempts
    @State private var gateAskBeforeRunning = false

    @State private var loadedRevision: Int?
    @State private var loadedId: String?
    @State private var busy = false
    @State private var statusMessage: String?
    @State private var errorMessage: String?

    private var store: QueryStore? { aux.store }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: 12) {
                        personaHeaderIdentity
                        Spacer(minLength: 8)
                        personaHeaderActions
                    }
                    VStack(alignment: .leading, spacing: 10) {
                        personaHeaderIdentity
                        personaHeaderActions
                    }
                }

                ViewThatFits(in: .horizontal) {
                    Picker("Section", selection: $detailTab) {
                        ForEach(PersonaDetailTab.allCases) { t in
                            Text(t.rawValue).tag(t)
                        }
                    }
                    .labelsHidden()
                    .pickerStyle(.segmented)

                    FlowLayout(spacing: 6) {
                        ForEach(PersonaDetailTab.allCases) { t in
                            Button {
                                detailTab = t
                            } label: {
                                Text(t.rawValue)
                                    .font(.callout.weight(detailTab == t ? .semibold : .regular))
                                    .padding(.horizontal, 10)
                                    .padding(.vertical, 4)
                                    .background(
                                        detailTab == t ? Color.accentColor : Color(nsColor: .controlBackgroundColor),
                                        in: RoundedRectangle(cornerRadius: 6, style: .continuous)
                                    )
                                    .overlay(
                                        RoundedRectangle(cornerRadius: 6, style: .continuous)
                                            .strokeBorder(Color(nsColor: .separatorColor), lineWidth: detailTab == t ? 0 : 0.5)
                                    )
                                    .foregroundStyle(detailTab == t ? .white : .primary)
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }

                if let errorMessage {
                    SettingsBanner(tone: .blocked, title: "Couldn't save persona", message: errorMessage) {
                        if errorMessage.contains("changed") {
                            Button("Reload") { Task { await store?.refetch(API.listPersonas()) } }
                        }
                    }
                }
                if let statusMessage {
                    SettingsBanner(tone: .done, title: statusMessage)
                }

                switch detailTab {
                case .profile: profileTab
                case .model: modelTab
                case .capabilities: capabilitiesTab
                case .connectors: connectorsTab
                case .memory: memoryTab
                }
            }
            .padding(20)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .frame(minWidth: 0, maxWidth: .infinity, maxHeight: .infinity)
        .onAppear { sync(from: persona) }
        .onChange(of: persona) { _, next in
            if loadedId != next.id || loadedRevision != next.revision {
                sync(from: next)
            }
        }
    }

    @ViewBuilder private var personaHeaderIdentity: some View {
        HStack(spacing: 12) {
            SettingsAvatarView(
                avatarURL: persona.avatarUrl,
                initials: shSetPersonaInitial(name: persona.name),
                colorHex: persona.color,
                size: 48
            )
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    Text(persona.name)
                        .font(.title3.weight(.semibold))
                        .lineLimit(1)
                        .truncationMode(.tail)
                    if persona.isDefault {
                        SettingsBadge(label: "Default", tone: .done)
                    }
                }
                Text("\(persona.chatCount) chats")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
        }
    }

    @ViewBuilder private var personaHeaderActions: some View {
        HStack(spacing: 8) {
            Button("Start Chat") { startChat() }
                .disabled(busy)
            if !persona.isDefault {
                Button("Set Default") { setDefault() }
                    .disabled(busy)
            }
            Button("Delete") { deletePersona() }
                .foregroundStyle(.red)
                .disabled(busy)
        }
    }

    @ViewBuilder private var profileTab: some View {
        SettingsCard("Avatar & Identity") {
            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 8) {
                    Button("Upload Photo…") { uploadAvatar() }.disabled(busy)
                    if persona.avatarUrl != nil {
                        Button("Remove Photo") { removeAvatar() }.disabled(busy)
                    }
                }
                Text(PersonaUIHelpers.avatarHint)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Divider()
            TextField("Name (up to \(PersonaUIHelpers.nameMax) chars)", text: $name)
                .textFieldStyle(.roundedBorder)
            Picker("Tone", selection: $tone) {
                ForEach(PersonaUIHelpers.tones) { t in
                    Text(t.label).tag(t.value)
                }
            }
            if let toneInfo = PersonaUIHelpers.tones.first(where: { $0.value == tone }) {
                Text(toneInfo.hint)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            VStack(alignment: .leading, spacing: 6) {
                Text("Color").font(.subheadline.weight(.medium))
                FlowLayout(spacing: 8) {
                    ForEach(PersonaUIHelpers.presetColors, id: \.self) { preset in
                        Button {
                            colorHex = preset
                        } label: {
                            Circle()
                                .fill(Color(cssHex: preset) ?? .gray)
                                .frame(width: 22, height: 22)
                                .overlay(Circle().strokeBorder(.white, lineWidth: colorHex.lowercased() == preset ? 2 : 0))
                        }
                        .buttonStyle(.plain)
                    }
                    ColorPicker("", selection: Binding(
                        get: { Color(cssHex: colorHex) ?? .accentColor },
                        set: { if let h = hexString(from: $0) { colorHex = h } }
                    ), supportsOpacity: false)
                    .labelsHidden()
                    TextField("#rrggbb", text: $colorHex)
                        .textFieldStyle(.roundedBorder)
                        .font(.callout.monospaced())
                        .frame(width: 96)
                }
                if let warning = PersonaUIHelpers.contrastWarning(hex: colorHex) {
                    Text("Low contrast (\(warning.ratio)). Suggested: \(warning.suggestion)")
                        .font(.caption)
                        .foregroundStyle(.orange)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Toggle("Offer in chat switcher and @ menu", isOn: $inChatList)
            VStack(alignment: .leading, spacing: 2) {
                Toggle("Suggest follow-up prompts after replies", isOn: $suggestFollowups)
                Text("Shows up to 3 clickable next prompts above the composer when useful. Turn off for casual or role-play personas.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.leading, 20)
            }
            VStack(alignment: .leading, spacing: 4) {
                Text("Custom instructions").font(.subheadline.weight(.medium))
                TextEditor(text: $instructions)
                    .font(.body)
                    .frame(height: 130)
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color(nsColor: .separatorColor)))
            }
            HStack {
                Spacer()
                Button(busy ? "Saving…" : "Save Profile") {
                    patchPersona(API.PersonaPatch(
                        color: shSetPersonaParseHex(input: colorHex) ?? persona.color,
                        customInstructions: String(instructions.prefix(PersonaUIHelpers.instructionsMax)),
                        inChatList: inChatList,
                        name: String(name.trimmingCharacters(in: .whitespacesAndNewlines).prefix(PersonaUIHelpers.nameMax)),
                        revision: persona.revision,
                        suggestFollowups: suggestFollowups,
                        tone: tone
                    ))
                }
                .buttonStyle(.borderedProminent)
                .disabled(busy || name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        SettingsPersonaVoiceCard(aux: aux, navigation: navigation, persona: persona)
            .id(persona.id)
    }

    @ViewBuilder private var modelTab: some View {
        let harnessGroups = store?.entry(API.listChatModels()).data ?? []
        let activeGroup = harnessGroups.first(where: { $0.harness.rawValue == harness })
        let models = activeGroup?.models ?? []
        let activeModel = models.first(where: { $0.id == model })

        SettingsCard("Model & Reasoning", subtitle: "Default harness, model, and effort for new chats with this persona.") {
            Picker("Default harness", selection: $harness) {
                Text("Auto").tag("")
                ForEach(harnessGroups, id: \.harness.rawValue) { g in
                    Text(g.available ? g.label : "\(g.label) (\(g.unavailableReason ?? "unavailable"))")
                        .tag(g.harness.rawValue)
                }
            }
            .onChange(of: harness) { _, _ in
                model = ""
                effort = ""
            }

            if !harness.isEmpty {
                Picker("Default model", selection: $model) {
                    Text("Auto / harness default").tag("")
                    ForEach(models, id: \.id) { m in
                        Text(m.label).tag(m.id)
                    }
                }
                if let efforts = activeModel?.efforts, !efforts.isEmpty {
                    Picker("Default effort", selection: $effort) {
                        Text("Automatic").tag("")
                        ForEach(efforts, id: \.rawValue) { e in
                            Text(e.rawValue.capitalized).tag(e.rawValue)
                        }
                    }
                }
            }

            HStack {
                Spacer()
                Button(busy ? "Saving…" : "Save Model Settings") {
                    let hPatch: API.PersonaPatch.DefaultHarness = harness.isEmpty ? .empty : API.PersonaPatch.DefaultHarness(rawValue: harness)
                    let mPatch: String = (harness.isEmpty || model.isEmpty) ? "auto" : model
                    let ePatch: API.PersonaPatch.DefaultEffort = (harness.isEmpty || effort.isEmpty) ? .default : API.PersonaPatch.DefaultEffort(rawValue: effort)
                    patchPersona(API.PersonaPatch(
                        defaultEffort: ePatch,
                        defaultHarness: hPatch,
                        defaultModel: mPatch,
                        revision: persona.revision
                    ))
                }
                .buttonStyle(.borderedProminent)
                .disabled(busy)
            }
        }
    }

    @ViewBuilder private var capabilitiesTab: some View {
        SettingsCard("Capabilities & Permissions") {
            Text("Capabilities").font(.subheadline.weight(.medium))
            Toggle("Code in repositories (clone, edit, commit branches)", isOn: $capCode)
            Toggle("Generate images", isOn: $capImages)
            VStack(alignment: .leading, spacing: 2) {
                Toggle("Code Mode in chats", isOn: $codeMode)
                Text("Lets it gather many read-only lookups with one short script (run_script), keeping only what it needs.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.leading, 20)
            }
            if capImages {
                Picker("Image engine", selection: $capImageEngine) {
                    Text("Inherit workspace setting").tag("")
                    Text("Auto").tag("auto")
                    Text("Codex").tag("codex")
                    Text("Antigravity").tag("antigravity")
                    Text("Gemini API").tag("gemini")
                }
            }
            Toggle("Render SVG images in chat replies", isOn: $capSvg)
            Toggle("Propose new personas from chats", isOn: $capPersonas)
            Toggle("Propose new connectors from chats", isOn: $capConnectors)
            Toggle("Propose & edit workflows from chats", isOn: $capWorkflows)

            Divider()
            Text("Repository favorites").font(.subheadline.weight(.medium))
            ForEach(repos, id: \.self) { url in
                HStack {
                    Text(url).font(.caption.monospaced()).lineLimit(1).truncationMode(.middle)
                    Spacer()
                    Button("Remove") { repos.removeAll { $0 == url } }
                        .buttonStyle(.borderless)
                        .foregroundStyle(.red)
                }
            }
            HStack {
                TextField("https://github.com/owner/repo or git@host:owner/repo", text: $newRepo)
                    .textFieldStyle(.roundedBorder)
                    .font(.caption.monospaced())
                Button("Add") {
                    switch PersonaUIHelpers.addRepo(to: repos, input: newRepo) {
                    case .success(let updated):
                        repos = updated
                        newRepo = ""
                        errorMessage = nil
                    case .failure(let err):
                        errorMessage = err.message
                    }
                }
            }

            HStack {
                Spacer()
                Button(busy ? "Saving…" : "Save Capabilities") {
                    let caps = API.PersonaCapabilities(
                        code: capCode,
                        connectors: capConnectors,
                        imageEngine: capImageEngine,
                        images: capImages,
                        personas: capPersonas,
                        svg: capSvg,
                        workflows: capWorkflows
                    )
                    patchPersona(API.PersonaPatch(
                        capabilities: caps,
                        codeMode: codeMode,
                        prGates: currentPRGatesPolicy(),
                        repos: repos,
                        revision: persona.revision,
                        vmDeps: currentVMDeps()
                    ))
                }
                .buttonStyle(.borderedProminent)
                .disabled(busy)
            }
        }

        vmDepsCard

        if capCode {
            prGatesCard
        }
    }

    private func currentVMDeps() -> API.PersonaVMDeps {
        API.PersonaVMDeps(
            docker: vmDocker,
            mac: vmMac,
            nixPolicy: vmNixPolicy,
            preinstalledPackages: vmPreinstalledPackages,
            unfree: vmUnfree
        )
    }

    @ViewBuilder private var vmDepsCard: some View {
        SettingsCard(
            "MicroVM Dependencies & Capabilities",
            subtitle: "Control how \(persona.name) installs pinned nixpkgs tools into its microVM and which opt-in runtime capabilities it may request."
        ) {
            if !capCode {
                SettingsBanner(
                    tone: .neutral,
                    title: "Coding is off for \(persona.name)",
                    message: "Enable “Code in repositories” above to give this persona a coding microVM."
                )
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Nix package installation")
                    .font(.subheadline.weight(.medium))
                Picker("Nix package installation", selection: $vmNixPolicy) {
                    Text("Ask").tag(API.PersonaNixPolicy.ask)
                    Text("Auto-allow").tag(API.PersonaNixPolicy.auto)
                    Text("Disabled").tag(API.PersonaNixPolicy.disabled)
                }
                .labelsHidden()
                .pickerStyle(.segmented)
                Text(nixPolicyFootnote)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }

            Divider()

            VStack(alignment: .leading, spacing: 10) {
                Text("Runtime capabilities")
                    .font(.subheadline.weight(.medium))
                vmCapRow(
                    title: "Sandboxed Docker",
                    subtitle: "Filtered per-turn Docker proxy (no privileged mode or host mounts).",
                    symbol: "shippingbox",
                    selection: $vmDocker
                )
                vmCapRow(
                    title: "Unfree Nix packages",
                    subtitle: "Allow proprietary nixpkgs attributes (NIXPKGS_ALLOW_UNFREE=1).",
                    symbol: "exclamationmark.shield",
                    selection: $vmUnfree
                )
                vmCapRow(
                    title: "macOS builds (sandbox)",
                    subtitle: "Run offline macOS builds & Swift tests via the mac CLI.",
                    symbol: "desktopcomputer",
                    selection: $vmMac
                )
            }

            Divider()

            VStack(alignment: .leading, spacing: 8) {
                HStack {
                    Text("Pre-installed Nix packages")
                        .font(.subheadline.weight(.medium))
                    Spacer()
                    Text("\(vmPreinstalledPackages.count) configured")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Text("Automatically available in \(persona.name)\u{2019}s microVMs from Vesper\u{2019}s pinned nixpkgs cache without prompting.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)

                if !vmPreinstalledPackages.isEmpty {
                    FlowLayout(spacing: 6) {
                        ForEach(vmPreinstalledPackages, id: \.self) { pkg in
                            HStack(spacing: 4) {
                                Text(pkg)
                                    .font(.caption.monospaced())
                                Button {
                                    vmPreinstalledPackages.removeAll { $0 == pkg }
                                } label: {
                                    Image(systemName: "xmark")
                                        .font(.system(size: 9, weight: .bold))
                                }
                                .buttonStyle(.plain)
                                .foregroundStyle(.secondary)
                            }
                            .padding(.horizontal, 8)
                            .padding(.vertical, 4)
                            .background(Color(nsColor: .controlBackgroundColor), in: Capsule())
                            .overlay(Capsule().strokeBorder(Color(nsColor: .separatorColor)))
                        }
                    }
                }

                HStack(spacing: 8) {
                    TextField("Add nixpkgs attr (e.g. ripgrep, rustc, ffmpeg)", text: $newPreinstalledPkg)
                        .textFieldStyle(.roundedBorder)
                        .font(.caption.monospaced())
                        .onSubmit { addPreinstalledPkg() }
                    Button("Add") { addPreinstalledPkg() }
                        .disabled(newPreinstalledPkg.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            }

            HStack {
                Button("Open shared Nix cache \u{2197}") {
                    navigation.selection = .runners
                }
                .buttonStyle(.link)
                .font(.caption)
                Spacer()
                Button(busy ? "Saving…" : "Save MicroVM Settings") {
                    patchPersona(API.PersonaPatch(
                        revision: persona.revision,
                        vmDeps: currentVMDeps()
                    ))
                }
                .buttonStyle(.borderedProminent)
                .disabled(busy)
            }
        }
    }

    private var nixPolicyFootnote: String {
        switch vmNixPolicy {
        case .ask:
            return "Packages in the workspace toolbox or repo recipe install immediately; new packages prompt you in chat."
        case .auto:
            return "Any pinned nixpkgs attribute installs automatically via the shared host Nix cache without prompting."
        case .disabled:
            return "Dynamic Nix package installation is disabled; only base image tools are available."
        default:
            return ""
        }
    }

    @ViewBuilder
    private func vmCapRow(
        title: String,
        subtitle: String,
        symbol: String,
        selection: Binding<API.PersonaVMCapMode>
    ) -> some View {
        HStack(alignment: .center, spacing: 12) {
            Image(systemName: symbol)
                .frame(width: 18)
                .foregroundStyle(.secondary)
            VStack(alignment: .leading, spacing: 2) {
                Text(title).font(.callout.weight(.medium))
                Text(subtitle)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: 8)
            Picker(title, selection: selection) {
                Text("Off").tag(API.PersonaVMCapMode.off)
                Text("Ask").tag(API.PersonaVMCapMode.ask)
                Text("Allow").tag(API.PersonaVMCapMode.allow)
            }
            .labelsHidden()
            .pickerStyle(.segmented)
            .frame(width: 156)
        }
    }

    private func addPreinstalledPkg() {
        guard let clean = enTlVmNormalizeNixAttr(raw: newPreinstalledPkg) else {
            errorMessage = "Invalid nixpkgs attribute name."
            return
        }
        if !vmPreinstalledPackages.contains(clean) {
            vmPreinstalledPackages.append(clean)
        }
        newPreinstalledPkg = ""
        errorMessage = nil
    }

    private var enabledGateCount: Int {
        [
            gatePRContract, gateCleanWorktree, gateDiffBudget, gateTestPaired, gateNoSecretsAndPatterns,
            gateBuild, gateLint, gateTests, gateCodegenSync, gateNoUnwiredExports,
        ].filter { $0 }.count
    }

    @ViewBuilder private var prGatesCard: some View {
        SettingsCard(
            "PR Quality Gates",
            subtitle: "Check-listable hard gates enforced for \(persona.name) on request_push and independently in a credential-free runner workspace. Spaces can also set a Space-level floor that personas can tighten, never weaken. Stack commands resolve from repo overrides → base-branch .vesper/gates.yaml → auto-inference."
        ) {
            VStack(alignment: .leading, spacing: 10) {
                VStack(alignment: .leading, spacing: 6) {
                    Text("Preset").font(.subheadline.weight(.medium))
                    ViewThatFits(in: .horizontal) {
                        Picker("Preset", selection: Binding(
                            get: { detectedGatePreset() },
                            set: { applyGatePreset($0) }
                        )) {
                            Text("Off").tag(API.PRGatePreset.off)
                            Text("Fast").tag(API.PRGatePreset.fast)
                            Text("Standard").tag(API.PRGatePreset.standard)
                            Text("Strict").tag(API.PRGatePreset.strict)
                            if detectedGatePreset() == .custom {
                                Text("Custom").tag(API.PRGatePreset.custom)
                            }
                        }
                        .labelsHidden()
                        .pickerStyle(.segmented)

                        Picker("Preset", selection: Binding(
                            get: { detectedGatePreset() },
                            set: { applyGatePreset($0) }
                        )) {
                            Text("Off").tag(API.PRGatePreset.off)
                            Text("Fast").tag(API.PRGatePreset.fast)
                            Text("Standard").tag(API.PRGatePreset.standard)
                            Text("Strict").tag(API.PRGatePreset.strict)
                            if detectedGatePreset() == .custom {
                                Text("Custom").tag(API.PRGatePreset.custom)
                            }
                        }
                        .labelsHidden()
                        .pickerStyle(.menu)
                    }
                }

                // Live strictness meter
                VStack(alignment: .leading, spacing: 4) {
                    HStack {
                        Text("Strictness: \(enabledGateCount) of 10 gates active")
                            .font(.caption.weight(.medium))
                            .foregroundStyle(.secondary)
                        Spacer()
                        SettingsBadge(
                            label: detectedGatePreset().rawValue.capitalized,
                            tone: enabledGateCount == 0 ? .neutral : (enabledGateCount >= 8 ? .done : .human)
                        )
                    }
                    ProgressView(value: Double(enabledGateCount), total: 10.0)
                        .tint(enabledGateCount >= 8 ? .green : .accentColor)
                }

                Divider()
                Text("Tier 1 — Structure, Scope & Security").font(.subheadline.weight(.medium))
                Toggle("PR contract enforced (title limit & required body sections)", isOn: $gatePRContract)
                if gatePRContract {
                    VStack(alignment: .leading, spacing: 6) {
                        Stepper("Max title length: \(gateMaxTitleLength) chars", value: $gateMaxTitleLength, in: 20...200, step: 4)
                        HStack(spacing: 8) {
                            Text("Required sections:")
                                .foregroundStyle(.secondary)
                            TextField("Problem, Change, Verification, Risk", text: $gateRequiredSectionsText)
                                .textFieldStyle(.roundedBorder)
                        }
                    }
                    .font(.caption)
                    .padding(.leading, 20)
                }
                Toggle("Clean worktree (fail if uncommitted or untracked files remain)", isOn: $gateCleanWorktree)
                Toggle("Diff size budget (exclude generated & lock files)", isOn: $gateDiffBudget)
                if gateDiffBudget {
                    HStack(spacing: 16) {
                        Stepper("Max lines: \(gateMaxChangedLines)", value: $gateMaxChangedLines, in: 20...20000, step: 50)
                        Stepper("Max files: \(gateMaxChangedFiles)", value: $gateMaxChangedFiles, in: 1...500, step: 1)
                    }
                    .font(.caption)
                    .padding(.leading, 20)
                }
                Toggle("Test-paired code changes (require test updates when source changes)", isOn: $gateTestPaired)
                Toggle("No secrets or forbidden diff patterns (ingestguard + repo regex rules)", isOn: $gateNoSecretsAndPatterns)

                Divider()
                Text("Tier 2 — Independent Runner Verification").font(.subheadline.weight(.medium))
                Toggle("Build / typecheck passes", isOn: $gateBuild)
                Toggle("Lint & format clean", isOn: $gateLint)
                Toggle("Tests pass (with VESPER_CHANGED_FILES)", isOn: $gateTests)
                Toggle("Codegen & lockfiles in sync", isOn: $gateCodegenSync)
                Toggle("No dead / unwired exports (CodeGraph: Go, Swift, TS, JS)", isOn: $gateNoUnwiredExports)

                if enabledGateCount > 0 {
                    Divider()
                    Text("Enforcement").font(.subheadline.weight(.medium))
                    if gatePRContract || gateDiffBudget || gateTests {
                        Toggle("Exempt draft PRs from body sections, diff budget, and full test run", isOn: $gateDraftExempt)
                    }
                    Toggle("Block 'Always allow repo' auto-push when any gate fails", isOn: $gateBlockAutoPush)
                    Toggle("Require explicit human override to push when gates fail", isOn: $gateRequireOverride)
                    Toggle("Ask me before running PR gates (I can still say \"skip PR gates\" any time)", isOn: $gateAskBeforeRunning)
                    Toggle("Automatically fix failed PR gates in a follow-up turn", isOn: $gateAutoRemediate)
                    if gateAutoRemediate {
                        Stepper("Max auto-remediation attempts: \(gateMaxRemediationAttempts)", value: $gateMaxRemediationAttempts, in: 1...5, step: 1)
                            .font(.caption)
                            .padding(.leading, 20)
                    }
                }

                Text("Tip: Ask \(persona.name) in chat to inspect a repo (`infer_repo_gates`) and draft `.vesper/gates.yaml`.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                HStack {
                    Spacer()
                    Button(busy ? "Saving…" : "Save PR Gates") {
                        patchPersona(API.PersonaPatch(
                            prGates: currentPRGatesPolicy(),
                            revision: persona.revision
                        ))
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(busy)
                }
            }
        }
    }

    private func detectedGatePreset() -> API.PRGatePreset {
        PRGateConfigDisplay.detectedPreset(for: currentPRGatesPolicy(includePreset: false))
    }

    private func applyGatePreset(_ preset: API.PRGatePreset) {
        gatePreset = preset
        if preset != .off && preset != .custom {
            gateRequiredSectionsText = ccChatPrGateFormatRequiredSections(sections: nil)
            gateDraftExempt = true
            gateAutoRemediate = true
            gateMaxRemediationAttempts = PRGateConfigDisplay.defaultMaxRemediationAttempts
        }
        switch preset {
        case .off:
            gatePRContract = false
            gateCleanWorktree = false
            gateDiffBudget = false
            gateTestPaired = false
            gateNoSecretsAndPatterns = false
            gateBuild = false
            gateLint = false
            gateTests = false
            gateCodegenSync = false
            gateNoUnwiredExports = false
        case .fast:
            gatePRContract = true
            gateMaxTitleLength = 72
            gateCleanWorktree = true
            gateDiffBudget = false
            gateTestPaired = false
            gateNoSecretsAndPatterns = true
            gateBuild = false
            gateLint = false
            gateTests = false
            gateCodegenSync = false
            gateNoUnwiredExports = false
            gateBlockAutoPush = true
            gateRequireOverride = true
        case .standard:
            gatePRContract = true
            gateMaxTitleLength = 72
            gateCleanWorktree = true
            gateDiffBudget = true
            gateMaxChangedLines = 600
            gateMaxChangedFiles = 15
            gateDraftExempt = true
            gateTestPaired = true
            gateNoSecretsAndPatterns = true
            gateBuild = true
            gateLint = true
            gateTests = true
            gateCodegenSync = false
            gateNoUnwiredExports = false
            gateBlockAutoPush = true
            gateRequireOverride = true
        case .strict:
            gatePRContract = true
            gateMaxTitleLength = 72
            gateCleanWorktree = true
            gateDiffBudget = true
            gateMaxChangedLines = 400
            gateMaxChangedFiles = 12
            gateDraftExempt = true
            gateTestPaired = true
            gateNoSecretsAndPatterns = true
            gateBuild = true
            gateLint = true
            gateTests = true
            gateCodegenSync = true
            gateNoUnwiredExports = true
            gateBlockAutoPush = true
            gateRequireOverride = true
        default:
            break
        }
    }

    private func currentPRGatesPolicy(includePreset: Bool = true) -> API.PersonaPRGates {
        API.PersonaPRGates(
            autoRemediate: gateAutoRemediate,
            blockAutoPush: gateBlockAutoPush,
            build: gateBuild,
            cleanWorktree: gateCleanWorktree,
            codegenSync: gateCodegenSync,
            diffBudget: gateDiffBudget,
            draftExempt: gateDraftExempt,
            lint: gateLint,
            maxChangedFiles: gateMaxChangedFiles,
            maxChangedLines: gateMaxChangedLines,
            maxRemediationAttempts: gateMaxRemediationAttempts,
            maxTitleLength: gateMaxTitleLength,
            noSecretsAndPatterns: gateNoSecretsAndPatterns,
            noUnwiredExports: gateNoUnwiredExports,
            prContract: gatePRContract,
            preset: includePreset ? detectedGatePreset() : nil,
            requireOverride: gateRequireOverride,
            requiredSections: ccChatPrGateParseRequiredSections(raw: gateRequiredSectionsText),
            runMode: gateAskBeforeRunning ? .ask : .always,
            testPaired: gateTestPaired,
            tests: gateTests
        )
    }

    @ViewBuilder private var connectorsTab: some View {
        let connectors = store?.entry(API.listConnectors()).data?.connectors ?? []
        SettingsCard("MCP Connectors", subtitle: "Select which workspace connectors \(persona.name) can call.") {
            if connectors.isEmpty {
                Text("No connectors configured yet. Add them in Integrations → Connectors.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            } else {
                ForEach(connectors, id: \.id) { c in
                    let enabled = c.personaIds.contains(persona.id)
                    HStack {
                        Toggle(isOn: Binding(
                            get: { enabled },
                            set: { on in toggleConnector(c, enabled: on) }
                        )) {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(c.name).font(.callout.weight(.medium))
                                Text("\(c.tools.count) tools · \(c.url)")
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                                    .lineLimit(1)
                                    .truncationMode(.middle)
                            }
                        }
                        Spacer()
                    }
                }
            }
        }
    }

    @ViewBuilder private var memoryTab: some View {
        let req = API.listMemories(about: .persona, personaId: persona.id)
        let entry = store?.entry(req)
        SettingsCard("\(persona.name)'s Memory", subtitle: "Memories private to \(persona.name).") {
            HStack {
                Button("Manage in Memory…") {
                    navigation.selection = .memory
                }
                Spacer()
            }
            if let memories = entry?.data?.memories {
                if memories.isEmpty {
                    Text("No entries yet.").font(.callout).foregroundStyle(.secondary)
                } else {
                    ForEach(memories, id: \.id) { m in
                        VStack(alignment: .leading, spacing: 2) {
                            Text(m.title).font(.callout.weight(.medium))
                            if !m.summary.isEmpty {
                                Text(m.summary)
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                                    .fixedSize(horizontal: false, vertical: true)
                            }
                        }
                        .padding(.vertical, 3)
                        Divider()
                    }
                }
            }
        }
        .task(id: persona.id) {
            store?.load(req)
        }
    }

    private func sync(from p: API.Persona) {
        loadedId = p.id
        loadedRevision = p.revision
        name = p.name
        tone = p.tone
        colorHex = p.color
        instructions = p.customInstructions
        inChatList = p.inChatList
        suggestFollowups = p.suggestFollowups ?? true
        harness = p.defaultHarness?.rawValue ?? ""
        model = p.defaultModel ?? ""
        effort = p.defaultEffort?.rawValue ?? ""
        capCode = p.capabilities.code
        capImages = p.capabilities.images
        capImageEngine = p.capabilities.imageEngine ?? ""
        capSvg = p.capabilities.svg ?? false
        capPersonas = p.capabilities.personas ?? false
        capConnectors = p.capabilities.connectors ?? false
        codeMode = p.codeMode ?? true
        capWorkflows = p.capabilities.workflows ?? false
        repos = p.repos
        if let vd = p.vmDeps {
            vmNixPolicy = vd.nixPolicy
            vmDocker = vd.docker
            vmUnfree = vd.unfree
            vmMac = vd.mac
            vmPreinstalledPackages = vd.preinstalledPackages
        } else {
            vmNixPolicy = p.capabilities.code ? .ask : .disabled
            vmDocker = p.capabilities.code ? .allow : .off
            vmUnfree = p.capabilities.code ? .ask : .off
            vmMac = p.capabilities.code ? .allow : .off
            vmPreinstalledPackages = []
        }
        let g = p.prGates
        gatePreset = g?.preset ?? .off
        gatePRContract = g?.prContract ?? false
        gateRequiredSectionsText = ccChatPrGateFormatRequiredSections(sections: g?.requiredSections)
        gateMaxTitleLength = g?.maxTitleLength ?? 72
        gateCleanWorktree = g?.cleanWorktree ?? false
        gateDiffBudget = g?.diffBudget ?? false
        gateMaxChangedLines = g?.maxChangedLines ?? 600
        gateMaxChangedFiles = g?.maxChangedFiles ?? 15
        gateDraftExempt = g?.draftExempt ?? true
        gateTestPaired = g?.testPaired ?? false
        gateNoSecretsAndPatterns = g?.noSecretsAndPatterns ?? false
        gateBuild = g?.build ?? false
        gateLint = g?.lint ?? false
        gateTests = g?.tests ?? false
        gateCodegenSync = g?.codegenSync ?? false
        gateNoUnwiredExports = g?.noUnwiredExports ?? false
        gateBlockAutoPush = g?.blockAutoPush ?? true
        gateRequireOverride = g?.requireOverride ?? true
        gateAutoRemediate = g?.autoRemediate ?? true
        gateMaxRemediationAttempts = g?.maxRemediationAttempts ?? PRGateConfigDisplay.defaultMaxRemediationAttempts
        gateAskBeforeRunning = g?.runMode == .ask
    }

    private func patchPersona(_ patch: API.PersonaPatch) {
        guard let store else { return }
        errorMessage = nil
        statusMessage = nil
        busy = true
        Task {
            defer { busy = false }
            do {
                let updated = try await store.mutate(API.updatePersona(id: persona.id, body: patch))
                await store.refetch(API.listPersonas())
                sync(from: updated)
                statusMessage = "Saved."
            } catch {
                errorMessage = settingsErrorText(error)
                if case .http(let status, _) = error as? APIError, status == 409 {
                    await store.refetch(API.listPersonas())
                }
            }
        }
    }

    private func setDefault() {
        guard let store else { return }
        errorMessage = nil
        busy = true
        Task {
            defer { busy = false }
            do {
                _ = try await store.mutate(API.setDefaultPersona(id: persona.id))
                await store.refetch(API.listPersonas())
                statusMessage = "\(persona.name) is now your default persona."
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func startChat() {
        guard let client = aux.client() else { return }
        errorMessage = nil
        busy = true
        Task {
            defer { busy = false }
            do {
                let chat = try await client.send(API.createChat(body: API.NewChat(personaId: persona.id)))
                aux.openInMainWindow("/chat/\(chat.id)")
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func deletePersona() {
        guard SettingsFilePanels.confirm(
            title: "Delete \(persona.name)?",
            message: PersonaUIHelpers.deleteConsequence(chatCount: persona.chatCount),
            confirmLabel: "Delete"
        ) else { return }
        guard let store else { return }
        errorMessage = nil
        busy = true
        Task {
            defer { busy = false }
            do {
                _ = try await store.mutate(API.deletePersona(id: persona.id, revision: persona.revision))
                onDeleted()
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func uploadAvatar() {
        guard let client = aux.client(), let store else { return }
        guard let picked = SettingsFilePanels.openImageForAvatar() else { return }
        if let err = PersonaUIHelpers.validateAvatarData(picked.data, fileName: picked.fileName, contentType: picked.mimeType) {
            errorMessage = err
            return
        }
        busy = true
        errorMessage = nil
        var form = APIMultipartForm()
        form.addFile("file", filename: picked.fileName, contentType: picked.mimeType.isEmpty ? "application/octet-stream" : picked.mimeType, data: picked.data)
        Task {
            defer { busy = false }
            do {
                _ = try await client.send(API.uploadPersonaAvatar(id: persona.id, body: form))
                await store.refetch(API.listPersonas())
                statusMessage = "Photo updated."
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func removeAvatar() {
        guard let store else { return }
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            do {
                _ = try await store.mutate(API.deletePersonaAvatar(id: persona.id))
                await store.refetch(API.listPersonas())
                statusMessage = "Photo removed."
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func toggleConnector(_ connector: API.Connector, enabled: Bool) {
        guard let store else { return }
        var ids = connector.personaIds
        if enabled {
            if !ids.contains(persona.id) { ids.append(persona.id) }
        } else {
            ids.removeAll { $0 == persona.id }
        }
        Task {
            do {
                _ = try await store.mutate(API.updateConnector(
                    id: connector.id,
                    body: API.ConnectorPatch(personaIds: ids, revision: connector.revision)
                ))
                await store.refetch(API.listConnectors())
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }
}
