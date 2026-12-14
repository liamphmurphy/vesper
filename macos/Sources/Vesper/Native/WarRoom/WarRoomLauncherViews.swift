import SwiftUI
import VesperCore

// MARK: - Launcher Form & Sheet (New Blind War Room)

struct WarRoomLauncherForm: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let personas: [API.Persona]
    let isSheet: Bool
    let onCancel: (() -> Void)?
    let onCreated: (WarRoomSessionDetail) -> Void

    @State private var title = ""
    @State private var prompt = ""
    @State private var contextSummary = ""
    @State private var defaultModel = ""
    @State private var personaModels: [String: String] = [:]
    @State private var selectedPersonaIds: [String] = []
    @State private var ephemeralPersonas: [WarRoomEphemeralPersonaInput] = []
    @State private var panelPreset = "auto"
    @State private var panelCount = 4
    @State private var generatingPanel = false
    @State private var launching = false
    @State private var errorMessage: String?

    private static let modelsRequest = API.listChatModels()

    private var modelGroups: [API.ChatHarnessModels] {
        context.store.entry(Self.modelsRequest).data ?? []
    }

    private var defaultSessionModelLabel: String {
        if let resolved = WarRoomLogic.defaultModelSpec(from: modelGroups) {
            let label = WarRoomLogic.modelDisplayLabel(spec: resolved, groups: modelGroups)
            return "Default (\(label))"
        }
        return "Default"
    }

    private static let ephemeralPalette = [
        "#6366f1", "#ec4899", "#14b8a6", "#f59e0b", "#8b5cf6", "#0ea5e9",
    ]

    private var totalSelectedCount: Int {
        selectedPersonaIds.count + ephemeralPersonas.count
    }

    private var hasValidEphemerals: Bool {
        ephemeralPersonas.allSatisfy { !$0.name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
    }

    private var canGeneratePanel: Bool {
        (!title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            || !prompt.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            && !generatingPanel
            && !launching
    }

    private var canLaunch: Bool {
        !title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            && !prompt.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            && totalSelectedCount >= WarRoomLogic.minPersonas
            && totalSelectedCount <= WarRoomLogic.maxPersonas
            && hasValidEphemerals
            && !launching
            && !generatingPanel
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            VStack(alignment: .leading, spacing: 6) {
                Text("Decision Title")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
                TextField("e.g., Migrate job queue from Postgres to NATS JetStream?", text: $title)
                    .textFieldStyle(.roundedBorder)
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Decision Prompt")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
                TextEditor(text: $prompt)
                    .font(theme.font(.body))
                    .frame(minHeight: 84, maxHeight: 140)
                    .padding(6)
                    .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 8))
                    .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Context & Constraints (optional)")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
                TextEditor(text: $contextSummary)
                    .font(theme.font(.small))
                    .frame(minHeight: 56, maxHeight: 100)
                    .padding(6)
                    .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 8))
                    .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))
            }

            VStack(alignment: .leading, spacing: 6) {
                HStack {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Default Model")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.secondaryText)
                        Text("Used for personas left on Default and for Phase 3 synthesis.")
                            .font(.system(size: 10))
                            .foregroundStyle(theme.palette.tertiaryText)
                    }
                    Spacer()
                    modelPickerMenu(selection: $defaultModel, defaultLabel: defaultSessionModelLabel, compact: false)
                }
            }

            VStack(alignment: .leading, spacing: 10) {
                HStack {
                    Text("Panel (\(totalSelectedCount)/\(WarRoomLogic.maxPersonas) \u{00B7} min \(WarRoomLogic.minPersonas))")
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.palette.secondaryText)
                    Spacer()
                    if totalSelectedCount < WarRoomLogic.minPersonas {
                        Text("Pick or generate at least \(WarRoomLogic.minPersonas)")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.swiftUIColor("state-human", fallback: .orange))
                    } else if totalSelectedCount > WarRoomLogic.maxPersonas {
                        Text("Max \(WarRoomLogic.maxPersonas) panelists")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                    }
                }

                // Temporary persona generator bar
                VStack(alignment: .leading, spacing: 8) {
                    HStack(spacing: 8) {
                        Label("Temporary Panel", systemImage: "sparkles")
                            .font(.system(size: theme.pointSize(.small), weight: .semibold))
                            .foregroundStyle(theme.palette.text)
                        Spacer()
                        Picker("Preset", selection: $panelPreset) {
                            Text("Auto").tag("auto")
                            Text("Architecture").tag("architecture")
                            Text("Product").tag("product")
                            Text("Red-Team").tag("red_team")
                        }
                        .labelsHidden()
                        .pickerStyle(.menu)
                        .controlSize(.small)

                        Picker("Count", selection: $panelCount) {
                            ForEach(WarRoomLogic.minPersonas...WarRoomLogic.maxPersonas, id: \.self) { n in
                                Text("\(n) personas").tag(n)
                            }
                        }
                        .labelsHidden()
                        .pickerStyle(.menu)
                        .controlSize(.small)

                        Button {
                            Task { await generateTemporaryPanel() }
                        } label: {
                            HStack(spacing: 4) {
                                if generatingPanel {
                                    ProgressView().controlSize(.mini)
                                } else {
                                    Image(systemName: "wand.and.stars")
                                }
                                Text(generatingPanel ? "Generating\u{2026}" : "Generate")
                            }
                        }
                        .buttonStyle(.vesper())
                        .controlSize(.small)
                        .disabled(!canGeneratePanel)

                        Button {
                            addBlankEphemeralPersona()
                        } label: {
                            Image(systemName: "plus")
                        }
                        .buttonStyle(.vesper())
                        .controlSize(.small)
                        .help("Add a custom temporary persona")
                        .disabled(totalSelectedCount >= WarRoomLogic.maxPersonas)
                    }

                    if !ephemeralPersonas.isEmpty {
                        VStack(spacing: 8) {
                            ForEach($ephemeralPersonas) { $ep in
                                ephemeralPersonaRow($ep)
                            }
                        }
                    } else {
                        Text("Generate a tailored set of one-off personas for this decision, or mix them with your saved personas below.")
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.palette.tertiaryText)
                    }
                }
                .padding(10)
                .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))

                if !personas.isEmpty {
                    Text("Saved Personas (optional)")
                        .font(.system(size: 11, weight: .medium))
                        .foregroundStyle(theme.palette.tertiaryText)
                    LazyVGrid(
                        columns: [GridItem(.adaptive(minimum: 168, maximum: 260), spacing: 8)],
                        alignment: .leading,
                        spacing: 8
                    ) {
                        ForEach(personas, id: \.id) { persona in
                            let isSelected = selectedPersonaIds.contains(persona.id)
                            let pColor = Color(cssHex: persona.color) ?? theme.palette.accent
                            VStack(alignment: .leading, spacing: 6) {
                                Button {
                                    togglePersona(persona.id)
                                } label: {
                                    HStack(spacing: 8) {
                                        WorkPersonaAvatarView(
                                            id: persona.id,
                                            handle: nil,
                                            name: persona.name,
                                            size: 24,
                                            preferCharacter: true
                                        )
                                        VStack(alignment: .leading, spacing: 1) {
                                            Text(persona.name)
                                                .font(.system(size: theme.pointSize(.small), weight: .semibold))
                                                .foregroundStyle(theme.palette.text)
                                                .lineLimit(1)
                                            Text(persona.tone.rawValue)
                                                .font(.system(size: 10))
                                                .foregroundStyle(theme.palette.tertiaryText)
                                                .lineLimit(1)
                                        }
                                        Spacer()
                                        Image(systemName: isSelected ? "checkmark.circle.fill" : "circle")
                                            .foregroundStyle(isSelected ? pColor : theme.palette.tertiaryText)
                                    }
                                    .contentShape(Rectangle())
                                }
                                .buttonStyle(.plain)

                                if isSelected {
                                    HStack(spacing: 6) {
                                        Text("Model")
                                            .font(.system(size: 10, weight: .medium))
                                            .foregroundStyle(theme.palette.tertiaryText)
                                        Spacer()
                                        modelPickerMenu(
                                            selection: personaModelBinding(for: persona.id),
                                            defaultLabel: "Default",
                                            compact: true
                                        )
                                    }
                                }
                            }
                            .padding(.horizontal, 10)
                            .padding(.vertical, 8)
                            .background(
                                isSelected ? pColor.opacity(0.14) : theme.palette.surface,
                                in: RoundedRectangle(cornerRadius: 8)
                            )
                            .overlay(
                                RoundedRectangle(cornerRadius: 8)
                                    .stroke(isSelected ? pColor : theme.palette.border, lineWidth: isSelected ? 1.5 : 1)
                            )
                        }
                    }
                }
            }

            if let errorMessage {
                Text(errorMessage)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            HStack(spacing: 10) {
                if isSheet, let onCancel {
                    Button("Cancel", action: onCancel)
                        .buttonStyle(.vesper())
                }
                Spacer()
                Button {
                    Task { await launch() }
                } label: {
                    HStack(spacing: 6) {
                        if launching {
                            ProgressView().controlSize(.small)
                        } else {
                            Image(systemName: "bolt.shield.fill")
                        }
                        Text(launching ? "Running Blind Deliberation\u{2026}" : "Launch Blind War Room")
                    }
                }
                .buttonStyle(.vesper(.primary))
                .disabled(!canLaunch)
            }
            .padding(.top, 4)
        }
        .padding(isSheet ? 0 : 18)
        .background(isSheet ? Color.clear : theme.palette.surface, in: RoundedRectangle(cornerRadius: 12))
        .overlay(
            Group {
                if !isSheet {
                    RoundedRectangle(cornerRadius: 12).stroke(theme.palette.border)
                }
            }
        )
        .onAppear {
            context.store.load(Self.modelsRequest)
            preselectIfEmpty()
        }
        .onChange(of: personas.count) { _, _ in
            preselectIfEmpty()
        }
    }

    private func personaModelBinding(for personaId: String) -> Binding<String> {
        Binding(
            get: { personaModels[personaId] ?? "" },
            set: { next in
                let trimmed = next.trimmingCharacters(in: .whitespacesAndNewlines)
                if trimmed.isEmpty {
                    personaModels.removeValue(forKey: personaId)
                } else {
                    personaModels[personaId] = trimmed
                }
            }
        )
    }

    @ViewBuilder
    private func modelPickerMenu(selection: Binding<String>, defaultLabel: String, compact: Bool) -> some View {
        let current = selection.wrappedValue.trimmingCharacters(in: .whitespacesAndNewlines)
        let labelText = WarRoomLogic.modelDisplayLabel(
            spec: current,
            groups: modelGroups,
            defaultLabel: defaultLabel
        )
        Menu {
            Button {
                selection.wrappedValue = ""
            } label: {
                if current.isEmpty {
                    Label(defaultLabel, systemImage: "checkmark")
                } else {
                    Text(defaultLabel)
                }
            }
            if !modelGroups.isEmpty {
                Divider()
                ForEach(modelGroups, id: \.harness.rawValue) { group in
                    Section(group.label) {
                        if !group.available {
                            let msg = group.checking == true
                                ? "Checking available models\u{2026}"
                                : (group.unavailableReason ?? "Unavailable")
                            Text(msg)
                        }
                        ForEach(group.models, id: \.id) { model in
                            let spec = WarRoomLogic.formatModelSpec(harness: group.harness.rawValue, model: model.id)
                            Button {
                                selection.wrappedValue = spec
                            } label: {
                                if current == spec {
                                    Label(model.label, systemImage: "checkmark")
                                } else {
                                    Text(model.label)
                                }
                            }
                            .disabled(!group.available)
                        }
                    }
                }
            }
        } label: {
            Text(labelText)
                .font(.system(size: compact ? 10 : theme.pointSize(.small)))
                .lineLimit(1)
        }
        .menuStyle(.borderedButton)
        .controlSize(compact ? .mini : .small)
        .fixedSize()
    }

    @ViewBuilder
    private func ephemeralPersonaRow(_ ep: Binding<WarRoomEphemeralPersonaInput>) -> some View {
        let epColor = Color(cssHex: ep.wrappedValue.color) ?? theme.palette.accent
        let epID = ep.wrappedValue.id
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                Circle()
                    .fill(epColor)
                    .frame(width: 8, height: 8)
                TextField("Persona name", text: ep.name)
                    .textFieldStyle(.roundedBorder)
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                TextField("Role / lens", text: ep.role)
                    .textFieldStyle(.roundedBorder)
                    .frame(width: 120)
                    .font(.system(size: 11))
                Text("TEMP")
                    .font(.system(size: 9, weight: .bold))
                    .padding(.horizontal, 5)
                    .padding(.vertical, 2)
                    .background(epColor.opacity(0.16), in: Capsule())
                    .foregroundStyle(epColor)
                Button {
                    ephemeralPersonas.removeAll { $0.id == epID }
                } label: {
                    Image(systemName: "xmark")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(theme.palette.tertiaryText)
                }
                .buttonStyle(.plain)
            }
            HStack(spacing: 8) {
                TextField("Perspective & instructions (optional)", text: ep.instructions)
                    .textFieldStyle(.roundedBorder)
                    .font(.system(size: 11))
                modelPickerMenu(selection: ep.model, defaultLabel: "Default", compact: true)
            }
        }
        .padding(10)
        .background(epColor.opacity(0.06), in: RoundedRectangle(cornerRadius: 8))
        .overlay(
            RoundedRectangle(cornerRadius: 8)
                .stroke(epColor.opacity(0.35), lineWidth: 1)
        )
    }

    private func preselectIfEmpty() {
        guard selectedPersonaIds.isEmpty, ephemeralPersonas.isEmpty, personas.count >= WarRoomLogic.minPersonas else { return }
        selectedPersonaIds = Array(personas.prefix(min(3, personas.count)).map(\.id))
    }

    private func togglePersona(_ id: String) {
        if let idx = selectedPersonaIds.firstIndex(of: id) {
            selectedPersonaIds.remove(at: idx)
        } else if totalSelectedCount < WarRoomLogic.maxPersonas {
            selectedPersonaIds.append(id)
        }
    }

    private func addBlankEphemeralPersona() {
        guard totalSelectedCount < WarRoomLogic.maxPersonas else { return }
        let idx = ephemeralPersonas.count
        ephemeralPersonas.append(
            WarRoomEphemeralPersonaInput(
                id: UUID().uuidString.lowercased(),
                name: "Panelist \(idx + 1)",
                role: "analyst",
                instructions: "",
                color: Self.ephemeralPalette[idx % Self.ephemeralPalette.count]
            )
        )
    }

    private func generateTemporaryPanel() async {
        guard let client = context.store.client, canGeneratePanel else { return }
        generatingPanel = true
        errorMessage = nil
        do {
            let trimmedContext = contextSummary.trimmingCharacters(in: .whitespacesAndNewlines)
            let req = SuggestWarRoomPanelRequest(
                title: title.trimmingCharacters(in: .whitespacesAndNewlines),
                prompt: prompt.trimmingCharacters(in: .whitespacesAndNewlines),
                contextSummary: trimmedContext.isEmpty ? nil : trimmedContext,
                count: panelCount,
                preset: panelPreset == "auto" ? nil : panelPreset
            )
            let resp = try await WarRoomAPI.suggestPanel(req, using: client)
            // Replace temporary panel and trim saved selections if needed so total <= maxPersonas.
            ephemeralPersonas = resp.personas.map { WarRoomEphemeralPersonaInput(from: $0) }
            let remainingSlots = max(0, WarRoomLogic.maxPersonas - ephemeralPersonas.count)
            if selectedPersonaIds.count > remainingSlots {
                selectedPersonaIds = Array(selectedPersonaIds.prefix(remainingSlots))
            }
        } catch {
            errorMessage = "Could not generate temporary panel: \(error.localizedDescription)"
        }
        generatingPanel = false
    }

    private func launch() async {
        guard let client = context.store.client, canLaunch else { return }
        launching = true
        errorMessage = nil
        do {
            let trimmedContext = contextSummary.trimmingCharacters(in: .whitespacesAndNewlines)
            let trimmedDefaultModel = defaultModel.trimmingCharacters(in: .whitespacesAndNewlines)
            var overrides: [String: String] = [:]
            for id in selectedPersonaIds {
                if let spec = personaModels[id]?.trimmingCharacters(in: .whitespacesAndNewlines), !spec.isEmpty {
                    overrides[id] = spec
                }
            }
            let req = CreateWarRoomSessionRequest(
                title: title.trimmingCharacters(in: .whitespacesAndNewlines),
                prompt: prompt.trimmingCharacters(in: .whitespacesAndNewlines),
                contextSummary: trimmedContext.isEmpty ? nil : trimmedContext,
                defaultModel: trimmedDefaultModel.isEmpty ? nil : trimmedDefaultModel,
                personaModels: overrides.isEmpty ? nil : overrides,
                personaIds: selectedPersonaIds,
                ephemeralPersonas: ephemeralPersonas.isEmpty ? nil : ephemeralPersonas,
                autoRun: true
            )
            let detail = try await WarRoomAPI.createSession(req, using: client)
            onCreated(detail)
        } catch {
            errorMessage = "Could not launch War Room: \(error.localizedDescription)"
        }
        launching = false
    }
}

struct WarRoomNewSessionSheet: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.vesperTheme) private var theme

    let personas: [API.Persona]
    let onCreated: (WarRoomSessionDetail) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            VStack(alignment: .leading, spacing: 4) {
                Text("New Blind War Room")
                    .vesperText(.heading, theme)
                Text("Each selected persona writes an isolated position paper before seeing any sibling's stance.")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.palette.secondaryText)
            }
            ScrollView {
                WarRoomLauncherForm(
                    personas: personas,
                    isSheet: true,
                    onCancel: { dismiss() },
                    onCreated: { detail in
                        onCreated(detail)
                        dismiss()
                    }
                )
            }
        }
        .padding(22)
        .frame(width: 660)
        .frame(maxHeight: 720)
        .background(theme.palette.background)
    }
}
