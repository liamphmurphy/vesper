import SwiftUI
import UniformTypeIdentifiers
import VesperCore

private enum MemoryScopeFilter: Hashable {
    case all
    case person
    case persona(String)
}

struct SettingsMemoryPane: View {
    let aux: AuxWindows
    @Bindable var navigation: SettingsNavigation

    @State private var scope: MemoryScopeFilter = .all
    @State private var searchText = ""
    @State private var typeFilter = ""
    @State private var includeRetired = false
    @State private var showingEditor = false
    @State private var editingMemory: API.Memory?
    @State private var showingImport = false
    @State private var busy = false
    @State private var sleepPassRunning = false
    @State private var resolvingInsightIds: Set<String> = []
    @State private var insightFilter: String = "all"
    @State private var reindexingFabric = false
    @State private var savingSourceKinds: Set<String> = []
    @State private var newExcludedFolderByKind: [String: String] = [:]
    @State private var showFabricSources = true
    @State private var errorMessage: String?
    @State private var statusMessage: String?

    private var store: QueryStore? { aux.store }
    private static let insightsRequest = SemanticSearchAPI.memoryInsights(status: "open")
    private static let sourceSettingsRequest = SemanticSearchAPI.sourceSettings()
    private static let semanticStatusRequest = SemanticSearchAPI.status()

    private var currentRequest: APIRequest<API.MemoryList> {
        let q = searchText.trimmingCharacters(in: .whitespacesAndNewlines)
        let about: API.MemoryAbout?
        let personaId: String?
        switch scope {
        case .all:
            about = .all
            personaId = nil
        case .person:
            about = .person
            personaId = nil
        case .persona(let id):
            about = .persona
            personaId = id
        }
        return API.listMemories(
            q: q.isEmpty ? nil : q,
            type: typeFilter.isEmpty ? nil : typeFilter,
            includeRetired: includeRetired ? true : nil,
            about: about,
            personaId: personaId
        )
    }

    var body: some View {
        let personas = store?.entry(API.listPersonas()).data?.personas ?? []
        let entry = store?.entry(currentRequest)
        let insightsData = store?.entry(Self.insightsRequest).data
        let sourceSettingsData = store?.entry(Self.sourceSettingsRequest).data
        let semanticStatus = store?.entry(Self.semanticStatusRequest).data
        let freshnessById = insightsData?.freshness ?? [:]

        SettingsScrollContainer {
            SettingsPaneHeader(
                "Memory & Context Fabric",
                subtitle: "What Vesper remembers about you, plus local on-device Auto-RAG recall and privacy across every app."
            ) {
                HStack(spacing: 8) {
                    Button(sleepPassRunning ? "Scanning…" : "Run Sleep Pass") {
                        runSleepPass()
                    }
                    .disabled(sleepPassRunning || busy)
                    Menu("Export") {
                        Button("Export JSON…") { exportJSON() }
                        Button("Export Markdown…") { exportMarkdown() }
                    }
                    Button("Import…") { showingImport = true }
                    Button("Add Memory") {
                        editingMemory = nil
                        showingEditor = true
                    }
                    .buttonStyle(.borderedProminent)
                }
            }

            if let insightsData {
                livingMemoryCard(data: insightsData)
            }

            if let sources = sourceSettingsData?.sources, !sources.isEmpty {
                contextFabricCard(sources: sources, status: semanticStatus)
            }

            SettingsCard {
                HStack(spacing: 10) {
                    Picker("Scope", selection: $scope) {
                        Text("All memories").tag(MemoryScopeFilter.all)
                        Text("About you").tag(MemoryScopeFilter.person)
                        ForEach(personas, id: \.id) { persona in
                            Text("\(persona.name)'s memory").tag(MemoryScopeFilter.persona(persona.id))
                        }
                    }
                    .frame(width: 200)

                    Picker("Type", selection: $typeFilter) {
                        Text("All types").tag("")
                        ForEach(MemoryUIHelpers.personaMemoryTypes, id: \.self) { t in
                            Text(MemoryUIHelpers.typeLabel(t)).tag(t)
                        }
                    }
                    .frame(width: 140)

                    TextField("Search memories…", text: $searchText)
                        .textFieldStyle(.roundedBorder)

                    Toggle("Retired", isOn: $includeRetired)
                        .toggleStyle(.checkbox)
                }
            }

            if let errorMessage {
                SettingsBanner(tone: .blocked, title: "Memory action failed", message: errorMessage)
            }
            if let statusMessage {
                SettingsBanner(tone: .done, title: statusMessage)
            }

            if let list = entry?.data {
                if list.memories.isEmpty {
                    SettingsCard {
                        Text("No memories match these filters.")
                            .foregroundStyle(.secondary)
                    }
                } else {
                    ScrollViewReader { proxy in
                        LazyVStack(spacing: 10) {
                            ForEach(list.memories, id: \.id) { memory in
                                memoryRow(memory, personas: personas, freshness: freshnessById[memory.id])
                                    .id(memory.id)
                            }
                        }
                        .onChange(of: navigation.memoryFocusId) { _, focusId in
                            if let focusId {
                                withAnimation { proxy.scrollTo(focusId, anchor: .center) }
                            }
                        }
                        .onAppear {
                            if let focusId = navigation.memoryFocusId {
                                proxy.scrollTo(focusId, anchor: .center)
                            }
                        }
                    }
                }

                SettingsCard {
                    HStack {
                        VStack(alignment: .leading, spacing: 2) {
                            Text("Danger zone").font(.subheadline.weight(.medium))
                            Text("Permanently remove every entry in the selected scope.")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                        Spacer()
                        Button("Forget Everything…") { forgetAll(listTotal: list.total) }
                            .foregroundStyle(.red)
                            .disabled(busy || list.memories.isEmpty)
                    }
                }
            } else if entry?.isFetching == true {
                SettingsCard {
                    HStack(spacing: 8) {
                        ProgressView().controlSize(.small)
                        Text("Loading memories…").foregroundStyle(.secondary)
                    }
                }
            } else {
                SettingsUnavailableCard(title: "Couldn't load memories", error: entry?.error) {
                    Task { await store?.refetch(currentRequest) }
                }
            }
        }
        .task {
            store?.load(API.listPersonas())
            store?.load(currentRequest)
            store?.load(Self.insightsRequest)
            store?.load(Self.sourceSettingsRequest)
            store?.load(Self.semanticStatusRequest)
        }
        .onChange(of: scope) { _, _ in store?.load(currentRequest) }
        .onChange(of: searchText) { _, _ in store?.load(currentRequest) }
        .onChange(of: typeFilter) { _, _ in store?.load(currentRequest) }
        .onChange(of: includeRetired) { _, _ in store?.load(currentRequest) }
        .sheet(isPresented: $showingEditor) {
            MemoryEditorSheet(
                existing: editingMemory,
                personas: personas,
                defaultPersonaId: { if case .persona(let id) = scope { return id }; return nil }()
            ) {
                showingEditor = false
                editingMemory = nil
                Task { await store?.refetch(currentRequest) }
            } onSave: { title, summary, body, type, tags, personaId in
                try await saveMemory(
                    existing: editingMemory,
                    title: title,
                    summary: summary,
                    body: body,
                    type: type,
                    tags: tags,
                    personaId: personaId
                )
            }
        }
        .sheet(isPresented: $showingImport) {
            MemoryImportSheet {
                showingImport = false
                Task { await store?.refetch(currentRequest) }
            } onImport: { entries in
                try await performImport(entries: entries)
            }
        }
    }

    private func memoryRow(_ m: API.Memory, personas: [API.Persona], freshness: MemoryFreshness?) -> some View {
        let focused = navigation.memoryFocusId == m.id
        let personaName = m.personaId.flatMap { pid in personas.first(where: { $0.id == pid })?.name }
        return SettingsCard {
            HStack(alignment: .top, spacing: 10) {
                VStack(alignment: .leading, spacing: 5) {
                    HStack(spacing: 6) {
                        Text(m.title).font(.headline)
                        SettingsBadge(label: MemoryUIHelpers.typeLabel(m.type), tone: .neutral)
                        if let personaName {
                            SettingsBadge(label: personaName, tone: .human)
                        }
                        if let spaceName = m.spaceName, !spaceName.isEmpty {
                            SettingsBadge(label: "Space: \(spaceName)", tone: .neutral)
                        }
                        if m.supersededBy != nil {
                            SettingsBadge(label: "Retired", tone: .blocked)
                        } else if let freshness {
                            if freshness.stale {
                                SettingsBadge(label: "Stale · \(freshness.daysSinceActive)d", tone: .human)
                            } else if freshness.label == "aging" {
                                SettingsBadge(label: "Aging", tone: .neutral)
                            }
                            if freshness.recallCount > 0 {
                                SettingsBadge(label: "Recalled \(freshness.recallCount)×", tone: .done)
                            }
                        }
                    }
                    if !m.summary.isEmpty {
                        Text(m.summary).font(.callout)
                    }
                    if !m.body.isEmpty && m.body != m.summary {
                        Text(m.body).font(.caption).foregroundStyle(.secondary).lineLimit(4)
                    }
                    HStack(spacing: 8) {
                        if !m.tags.isEmpty {
                            Text(m.tags.map { "#\($0)" }.joined(separator: " "))
                                .font(.caption.monospaced())
                                .foregroundStyle(.secondary)
                        }
                        Text("Updated \(SettingsDateFormatter.relative(m.updatedAt))")
                            .font(.caption)
                            .foregroundStyle(.tertiary)
                    }
                }
                Spacer()
                HStack(spacing: 6) {
                    if m.supersededBy != nil {
                        Button("Restore") { restoreMemory(m) }
                    }
                    Button("Edit") {
                        editingMemory = m
                        showingEditor = true
                    }
                    Button("Delete") { deleteMemory(m) }
                        .foregroundStyle(.red)
                }
            }
        }
        .overlay(
            RoundedRectangle(cornerRadius: 10, style: .continuous)
                .strokeBorder(focused ? Color.accentColor : Color.clear, lineWidth: focused ? 2 : 0)
        )
    }

    private func saveMemory(
        existing: API.Memory?,
        title: String,
        summary: String,
        body: String,
        type: String,
        tags: [String],
        personaId: String?
    ) async throws {
        guard let store else { throw APIError.unreachable }
        if let existing {
            _ = try await store.mutate(API.updateMemory(
                id: existing.id,
                body: API.MemoryPatch(body: body, summary: summary, tags: tags, title: title, type: type)
            ))
            statusMessage = "Memory updated."
        } else {
            _ = try await store.mutate(API.createMemory(body: API.MemoryCreate(
                body: body,
                personaId: personaId,
                summary: summary,
                tags: tags,
                title: title,
                type: type
            )))
            statusMessage = "Memory saved."
        }
    }

    private func restoreMemory(_ m: API.Memory) {
        guard let store else { return }
        errorMessage = nil
        busy = true
        Task {
            defer { busy = false }
            do {
                _ = try await store.mutate(API.updateMemory(id: m.id, body: API.MemoryPatch(restore: true)))
                await store.refetch(currentRequest)
                statusMessage = "Memory restored."
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func deleteMemory(_ m: API.Memory) {
        guard SettingsFilePanels.confirm(
            title: "Delete “\(m.title)”?",
            message: "Personas will no longer recall this memory.",
            confirmLabel: "Delete"
        ) else { return }
        guard let store else { return }
        errorMessage = nil
        busy = true
        Task {
            defer { busy = false }
            do {
                _ = try await store.mutate(API.deleteMemory(id: m.id))
                await store.refetch(currentRequest)
                statusMessage = "Deleted “\(m.title)”."
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func forgetAll(listTotal: Int) {
        guard SettingsFilePanels.confirm(
            title: "Forget all memories in this scope?",
            message: "This deletes \(listTotal) memories and cannot be undone.",
            confirmLabel: "Forget All"
        ) else { return }
        guard let store else { return }
        let about: API.MemoryAbout?
        let personaId: String?
        switch scope {
        case .all: about = .all; personaId = nil
        case .person: about = .person; personaId = nil
        case .persona(let id): about = .persona; personaId = id
        }
        errorMessage = nil
        busy = true
        Task {
            defer { busy = false }
            do {
                _ = try await store.mutate(API.deleteAllMemories(confirm: true, about: about, personaId: personaId))
                await store.refetch(currentRequest)
                statusMessage = "Cleared memories."
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func performImport(entries: [API.MemoryImportEntry]) async throws -> API.MemoryImportResult {
        guard let store else { throw APIError.unreachable }
        let res = try await store.mutate(API.importMemories(body: API.MemoryImport(memories: entries)))
        statusMessage = "Imported \(res.created) new, updated \(res.updated)\(res.failed.isEmpty ? "" : ", \(res.failed.count) failed")."
        return res
    }

    // MARK: - Universal Context Fabric & Recall Privacy

    private func contextFabricCard(sources: [SemanticSourceSetting], status: SemanticSearchStatus?) -> some View {
        let totalDocs = sources.reduce(0) { $0 + $1.docs }
        let totalChunks = sources.reduce(0) { $0 + $1.chunks }
        let enabledCount = sources.filter(\.enabled).count
        let localOnlyCount = sources.filter(\.localOnly).count

        return SettingsCard {
            VStack(alignment: .leading, spacing: 12) {
                HStack(alignment: .center, spacing: 10) {
                    ZStack {
                        RoundedRectangle(cornerRadius: 8, style: .continuous)
                            .fill(Color.accentColor.opacity(0.12))
                            .frame(width: 32, height: 32)
                        Image(systemName: "lock.shield")
                            .font(.system(size: 14, weight: .semibold))
                            .foregroundStyle(Color.accentColor)
                    }

                    VStack(alignment: .leading, spacing: 2) {
                        HStack(spacing: 6) {
                            Text("Universal Context Fabric")
                                .font(.headline)
                            SettingsBadge(label: "\(enabledCount)/\(sources.count) active", tone: .done)
                            if localOnlyCount > 0 {
                                SettingsBadge(label: "\(localOnlyCount) Local-Only", tone: .human)
                            }
                            if status?.throttled == true {
                                SettingsBadge(label: "Eco Mode", tone: .neutral)
                            }
                        }
                        HStack(spacing: 6) {
                            Text(RelatedContextLogic.modelDisplayName(status?.model ?? ""))
                                .font(.caption)
                                .foregroundStyle(.secondary)
                            Text("\u{00B7} \(totalDocs) docs \u{00B7} \(totalChunks) vectors on-device")
                                .font(.caption.monospacedDigit())
                                .foregroundStyle(.tertiary)
                        }
                    }

                    Spacer()

                    Button {
                        runFabricReindex()
                    } label: {
                        HStack(spacing: 5) {
                            if reindexingFabric {
                                ProgressView().controlSize(.mini)
                            } else {
                                Image(systemName: "arrow.clockwise")
                                    .font(.caption)
                            }
                            Text(reindexingFabric ? "Reindexing\u{2026}" : "Reindex Now")
                        }
                    }
                    .controlSize(.small)
                    .disabled(reindexingFabric)

                    Button {
                        withAnimation(.easeInOut(duration: 0.16)) {
                            showFabricSources.toggle()
                        }
                    } label: {
                        Image(systemName: showFabricSources ? "chevron.up" : "chevron.down")
                            .font(.caption.weight(.semibold))
                            .foregroundStyle(.secondary)
                            .frame(width: 22, height: 22)
                    }
                    .buttonStyle(.plain)
                    .help(showFabricSources ? "Collapse source controls" : "Expand source controls")
                }

                if showFabricSources {
                    Divider()

                    VStack(spacing: 8) {
                        ForEach(sources) { src in
                            contextSourceRow(src)
                        }
                    }
                }
            }
        }
    }

    private func contextSourceRow(_ src: SemanticSourceSetting) -> some View {
        let saving = savingSourceKinds.contains(src.sourceKind)
        let supportsFolders = src.sourceKind == "page" || src.sourceKind == "mail" || !src.excludedFolders.isEmpty
        let tint = fabricSourceColor(src.sourceKind)

        return VStack(alignment: .leading, spacing: 7) {
            HStack(alignment: .center, spacing: 10) {
                ZStack {
                    RoundedRectangle(cornerRadius: 7, style: .continuous)
                        .fill(tint.opacity(src.enabled ? 0.14 : 0.06))
                        .frame(width: 28, height: 28)
                    Image(systemName: RelatedContextLogic.kindIcon(src.sourceKind))
                        .font(.system(size: 12, weight: .semibold))
                        .foregroundStyle(src.enabled ? tint : .secondary)
                }

                VStack(alignment: .leading, spacing: 1) {
                    HStack(spacing: 6) {
                        Text(src.label.isEmpty ? RelatedContextLogic.kindDisplayName(src.sourceKind) : src.label)
                            .font(.subheadline.weight(.semibold))
                            .foregroundStyle(src.enabled ? .primary : .secondary)
                        Text("\(src.docs) docs \u{00B7} \(src.chunks) chunks")
                            .font(.caption2.monospacedDigit())
                            .foregroundStyle(.tertiary)
                        if src.sourceKind == "mail" {
                            SettingsBadge(label: "Untrusted framing", tone: .human)
                        }
                    }
                    if !src.description.isEmpty {
                        Text(src.description)
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                    }
                }

                Spacer(minLength: 8)

                Button {
                    updateSourceSetting(src, enabled: src.enabled, localOnly: !src.localOnly, excludedFolders: src.excludedFolders)
                } label: {
                    HStack(spacing: 4) {
                        Image(systemName: src.localOnly ? "lock.fill" : "lock.open")
                            .font(.caption2.weight(.semibold))
                        Text(src.localOnly ? "Local Only" : "Cloud + Local")
                            .font(.caption2.weight(.semibold))
                    }
                    .foregroundStyle(src.localOnly ? Color.orange : Color.secondary)
                    .padding(.horizontal, 8)
                    .padding(.vertical, 4)
                    .background(
                        src.localOnly ? Color.orange.opacity(0.14) : Color.primary.opacity(0.05),
                        in: Capsule()
                    )
                    .overlay(
                        Capsule().stroke(src.localOnly ? Color.orange.opacity(0.4) : Color.primary.opacity(0.1))
                    )
                }
                .buttonStyle(.plain)
                .disabled(saving || !src.enabled)
                .help("When Local Only is on, Auto-RAG only injects items from this source when chatting with a local model (MLX, Ollama, or Apple Foundation Models).")

                Toggle(
                    "",
                    isOn: Binding(
                        get: { src.enabled },
                        set: { next in
                            updateSourceSetting(src, enabled: next, localOnly: src.localOnly, excludedFolders: src.excludedFolders)
                        }
                    )
                )
                .toggleStyle(.switch)
                .labelsHidden()
                .controlSize(.small)
                .disabled(saving)
            }

            if supportsFolders && src.enabled {
                HStack(spacing: 6) {
                    Text(src.sourceKind == "mail" ? "Excluded mailboxes:" : "Excluded folders:")
                        .font(.caption2)
                        .foregroundStyle(.tertiary)

                    ForEach(src.excludedFolders, id: \.self) { folder in
                        HStack(spacing: 4) {
                            Text(folder)
                                .font(.caption2.monospaced())
                            Button {
                                let remaining = src.excludedFolders.filter { $0 != folder }
                                updateSourceSetting(src, enabled: src.enabled, localOnly: src.localOnly, excludedFolders: remaining)
                            } label: {
                                Image(systemName: "xmark")
                                    .font(.system(size: 8, weight: .bold))
                            }
                            .buttonStyle(.plain)
                        }
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(Color.primary.opacity(0.06), in: Capsule())
                    }

                    TextField(
                        src.sourceKind == "mail" ? "Add mailbox\u{2026}" : "Add folder (e.g. Private/)\u{2026}",
                        text: Binding(
                            get: { newExcludedFolderByKind[src.sourceKind] ?? "" },
                            set: { newExcludedFolderByKind[src.sourceKind] = $0 }
                        )
                    )
                    .textFieldStyle(.roundedBorder)
                    .controlSize(.mini)
                    .frame(width: 170)
                    .onSubmit {
                        addExcludedFolder(for: src)
                    }

                    Button("Exclude") {
                        addExcludedFolder(for: src)
                    }
                    .controlSize(.mini)
                    .disabled((newExcludedFolderByKind[src.sourceKind] ?? "").trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || saving)

                    Spacer()
                }
                .padding(.leading, 38)
            }
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 8)
        .background(Color.primary.opacity(0.025), in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(Color.primary.opacity(0.07)))
    }

    private func fabricSourceColor(_ kind: String) -> Color {
        switch kind {
        case "page": return .accentColor
        case "recording": return .pink
        case "mail": return .orange
        case "calendar": return .blue
        case "annotation": return .yellow
        case "sheet": return .green
        case "memory": return .teal
        case "chat": return .indigo
        case "library": return .purple
        default: return .secondary
        }
    }

    private func addExcludedFolder(for src: SemanticSourceSetting) {
        let raw = (newExcludedFolderByKind[src.sourceKind] ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        guard !raw.isEmpty else { return }
        newExcludedFolderByKind[src.sourceKind] = ""
        guard !src.excludedFolders.contains(raw) else { return }
        updateSourceSetting(src, enabled: src.enabled, localOnly: src.localOnly, excludedFolders: src.excludedFolders + [raw])
    }

    private func updateSourceSetting(
        _ src: SemanticSourceSetting,
        enabled: Bool,
        localOnly: Bool,
        excludedFolders: [String]
    ) {
        guard let store else { return }
        errorMessage = nil
        savingSourceKinds.insert(src.sourceKind)
        Task {
            defer { savingSourceKinds.remove(src.sourceKind) }
            do {
                _ = try await store.mutate(
                    SemanticSearchAPI.updateSourceSetting(
                        sourceKind: src.sourceKind,
                        enabled: enabled,
                        localOnly: localOnly,
                        excludedFolders: excludedFolders
                    ),
                    invalidating: QueryInvalidation(resources: ["search"])
                )
                await store.refetch(Self.sourceSettingsRequest)
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func runFabricReindex() {
        guard let store, !reindexingFabric else { return }
        errorMessage = nil
        reindexingFabric = true
        Task {
            defer { reindexingFabric = false }
            do {
                let res = try await store.mutate(
                    SemanticSearchAPI.reindex(),
                    invalidating: QueryInvalidation(resources: ["search"])
                )
                await store.refetch(Self.sourceSettingsRequest)
                await store.refetch(Self.semanticStatusRequest)
                statusMessage = res.embedded == 0
                    ? "Context Fabric is up to date (\(res.skipped) unchanged items)."
                    : "Reindexed \(res.embedded) updated \(res.embedded == 1 ? "item" : "items") across all Vesper sources."
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    // MARK: - Living Memory & Sleep Consolidator

    @ViewBuilder
    private func livingMemoryCard(data: MemoryInsightsResponse) -> some View {
        let filtered = data.insights.filter { insightFilter == "all" || $0.kind == insightFilter }
        if data.counts.total > 0 || sleepPassRunning {
            SettingsCard {
                VStack(alignment: .leading, spacing: 10) {
                    HStack(spacing: 8) {
                        Image(systemName: "sparkles")
                            .foregroundStyle(.secondary)
                        VStack(alignment: .leading, spacing: 1) {
                            Text("Living Memory Review")
                                .font(.headline)
                            Text("Local Sleep Consolidator suggestions — nothing changes until you review.")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                        Spacer()
                        Picker("Kind", selection: $insightFilter) {
                            Text("All (\(data.counts.total))").tag("all")
                            if data.counts.contradiction > 0 {
                                Text("Conflicts (\(data.counts.contradiction))").tag("contradiction")
                            }
                            if data.counts.stale > 0 {
                                Text("Stale (\(data.counts.stale))").tag("stale")
                            }
                            if data.counts.synthesis > 0 {
                                Text("Synthesis (\(data.counts.synthesis))").tag("synthesis")
                            }
                        }
                        .pickerStyle(.segmented)
                        .labelsHidden()
                        .frame(maxWidth: 340)
                    }

                    if filtered.isEmpty {
                        Text("No open suggestions in this category.")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    } else {
                        VStack(alignment: .leading, spacing: 8) {
                            ForEach(filtered.prefix(12)) { insight in
                                insightRow(insight)
                            }
                        }
                    }
                }
            }
        }
    }

    private func insightRow(_ insight: MemoryInsight) -> some View {
        let resolving = resolvingInsightIds.contains(insight.id)
        let badgeTone: SettingsBadgeTone = switch insight.kind {
        case "contradiction": .blocked
        case "stale": .human
        default: .done
        }
        let badgeLabel: String = switch insight.kind {
        case "contradiction": "Conflict"
        case "stale": "Stale"
        default: "Synthesis"
        }

        return VStack(alignment: .leading, spacing: 6) {
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                SettingsBadge(label: badgeLabel, tone: badgeTone)
                Text(insight.title)
                    .font(.subheadline.weight(.semibold))
                    .lineLimit(1)
                Spacer()
                if insight.confidence > 0 {
                    Text("\(Int((min(1, max(0, insight.confidence)) * 100).rounded()))%")
                        .font(.caption2.monospaced())
                        .foregroundStyle(.secondary)
                }
            }

            if !insight.summary.isEmpty {
                Text(insight.summary)
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }

            if !insight.sourceRefs.isEmpty {
                HStack(spacing: 6) {
                    ForEach(insight.sourceRefs) { ref in
                        Button {
                            openInsightRef(ref)
                        } label: {
                            HStack(spacing: 4) {
                                Image(systemName: ref.kind == "memory" ? "bookmark" : "doc.text")
                                    .font(.caption2)
                                if let role = ref.role, role == "newer" || role == "older" {
                                    Text("\(role.capitalized):")
                                        .font(.caption2.weight(.semibold))
                                        .foregroundStyle(.secondary)
                                }
                                Text(ref.title)
                                    .font(.caption)
                                    .lineLimit(1)
                            }
                            .padding(.horizontal, 8)
                            .padding(.vertical, 3)
                            .background(Color.primary.opacity(0.06), in: Capsule())
                        }
                        .buttonStyle(.plain)
                    }
                }
            }

            HStack(spacing: 8) {
                switch insight.kind {
                case "contradiction":
                    Button("Retire Older") {
                        resolveInsight(insight, action: "retire_older", successMessage: "Retired older contradicting memory (reversible via Retired).")
                    }
                    .buttonStyle(.borderedProminent)
                    .controlSize(.small)
                    .disabled(resolving)
                    Button("Keep Both") {
                        resolveInsight(insight, action: "dismiss", successMessage: "Dismissed conflict suggestion.")
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .disabled(resolving)
                case "stale":
                    Button("Keep Fresh") {
                        resolveInsight(insight, action: "keep_fresh", successMessage: "Marked memory fresh.")
                    }
                    .buttonStyle(.borderedProminent)
                    .controlSize(.small)
                    .disabled(resolving)
                    Button("Forget") {
                        resolveInsight(insight, action: "forget_target", successMessage: "Forgot stale memory.")
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .foregroundStyle(.red)
                    .disabled(resolving)
                    Button("Dismiss") {
                        resolveInsight(insight, action: "dismiss", successMessage: "Dismissed staleness notice.")
                    }
                    .buttonStyle(.plain)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .disabled(resolving)
                default:
                    Button("Mark Reviewed") {
                        resolveInsight(insight, action: "accept", successMessage: "Marked synthesis reviewed.")
                    }
                    .buttonStyle(.borderedProminent)
                    .controlSize(.small)
                    .disabled(resolving)
                    Button("Dismiss") {
                        resolveInsight(insight, action: "dismiss", successMessage: "Dismissed synthesis suggestion.")
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .disabled(resolving)
                }
                Spacer()
            }
        }
        .padding(10)
        .background(Color.primary.opacity(0.03), in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(Color.primary.opacity(0.08)))
    }

    private func openInsightRef(_ ref: MemoryInsightRef) {
        if ref.kind == "memory" {
            navigation.memoryFocusId = ref.id
            return
        }
        if !ref.href.isEmpty {
            aux.openInMainWindow(ref.href)
        }
    }

    private func runSleepPass() {
        guard let store else { return }
        errorMessage = nil
        sleepPassRunning = true
        Task {
            defer { sleepPassRunning = false }
            do {
                let res = try await store.mutate(
                    SemanticSearchAPI.runMemorySleepPass(),
                    invalidating: QueryInvalidation(resources: ["memories", "search"])
                )
                await store.refetch(Self.insightsRequest)
                statusMessage = res.counts.total == 0
                    ? "Sleep pass finished — no conflicts, stale entries, or unlinked clusters."
                    : "Sleep pass finished — \(res.counts.total) reviewable Living Memory \(res.counts.total == 1 ? "insight" : "insights")."
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func resolveInsight(_ insight: MemoryInsight, action: String, successMessage: String) {
        guard let store else { return }
        errorMessage = nil
        resolvingInsightIds.insert(insight.id)
        Task {
            defer { resolvingInsightIds.remove(insight.id) }
            do {
                _ = try await store.mutate(
                    SemanticSearchAPI.resolveMemoryInsight(id: insight.id, action: action),
                    invalidating: QueryInvalidation(resources: ["memories", "search"])
                )
                await store.refetch(Self.insightsRequest)
                await store.refetch(currentRequest)
                statusMessage = successMessage
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func exportJSON() {
        guard let client = aux.client() else { return }
        Task {
            do {
                let exp = try await client.send(API.exportMemories())
                let encoder = JSONEncoder()
                encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
                let data = try encoder.encode(exp)
                if let url = try SettingsFilePanels.saveData(data, defaultName: "vesper-memories.json", contentType: .json, title: "Export Memories JSON") {
                    statusMessage = "Exported \(url.lastPathComponent)."
                }
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }

    private func exportMarkdown() {
        guard let client = aux.client() else { return }
        Task {
            do {
                let exp = try await client.send(API.exportMemories())
                let md = MemoryUIHelpers.exportMarkdown(memories: exp.memories, exportedAt: exp.exportedAt)
                if let url = try SettingsFilePanels.saveText(md, defaultName: "vesper-memories.md", contentType: .plainText, title: "Export Memories Markdown") {
                    statusMessage = "Exported \(url.lastPathComponent)."
                }
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }
}

private struct MemoryEditorSheet: View {
    let existing: API.Memory?
    let personas: [API.Persona]
    let defaultPersonaId: String?
    let onDismiss: () -> Void
    let onSave: (String, String, String, String, [String], String?) async throws -> Void

    @State private var title = ""
    @State private var summary = ""
    @State private var bodyText = ""
    @State private var type = "preference"
    @State private var tagsText = ""
    @State private var selectedPersonaId: String = ""
    @State private var saving = false
    @State private var error: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(existing == nil ? "Add Memory" : "Edit Memory")
                .font(.title3.weight(.semibold))

            Form {
                if existing == nil {
                    Picker("Owner", selection: $selectedPersonaId) {
                        Text("About you (Person)").tag("")
                        ForEach(personas, id: \.id) { p in
                            Text(p.name).tag(p.id)
                        }
                    }
                }
                TextField("Title", text: $title)
                TextField("Summary (one line)", text: $summary)
                Picker("Type", selection: $type) {
                    let choices = selectedPersonaId.isEmpty ? MemoryUIHelpers.memoryTypes : MemoryUIHelpers.personaMemoryTypes
                    ForEach(choices, id: \.self) { t in
                        Text(MemoryUIHelpers.typeLabel(t)).tag(t)
                    }
                }
                TextField("Tags (comma separated)", text: $tagsText)
                VStack(alignment: .leading, spacing: 4) {
                    Text("Body (optional)").font(.caption).foregroundStyle(.secondary)
                    TextEditor(text: $bodyText)
                        .font(.body)
                        .frame(height: 110)
                        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color(nsColor: .separatorColor)))
                }
            }
            .formStyle(.grouped)

            if let error {
                Text(error).foregroundStyle(.red).font(.callout)
            }

            HStack {
                Spacer()
                Button("Cancel", action: onDismiss)
                Button(saving ? "Saving…" : "Save") { save() }
                    .buttonStyle(.borderedProminent)
                    .disabled(saving || title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(20)
        .frame(width: 520, height: 470)
        .onAppear {
            if let existing {
                title = existing.title
                summary = existing.summary
                bodyText = existing.body
                type = existing.type
                tagsText = existing.tags.joined(separator: ", ")
                selectedPersonaId = existing.personaId ?? ""
            } else {
                selectedPersonaId = defaultPersonaId ?? ""
            }
        }
    }

    private func save() {
        saving = true
        error = nil
        let cleanTitle = title.trimmingCharacters(in: .whitespacesAndNewlines)
        let cleanSummary = summary.trimmingCharacters(in: .whitespacesAndNewlines)
        let cleanBody = bodyText.trimmingCharacters(in: .whitespacesAndNewlines)
        let tags = MemoryUIHelpers.parseTags(tagsText)
        let pid = selectedPersonaId.isEmpty ? nil : selectedPersonaId
        Task {
            defer { saving = false }
            do {
                try await onSave(cleanTitle, cleanSummary, cleanBody, type, tags, pid)
                onDismiss()
            } catch {
                self.error = settingsErrorText(error)
            }
        }
    }
}

private struct MemoryImportSheet: View {
    let onDone: () -> Void
    let onImport: ([API.MemoryImportEntry]) async throws -> API.MemoryImportResult

    @State private var rawInput = ""
    @State private var copiedPrompt = false
    @State private var importing = false
    @State private var error: String?

    var body: some View {
        let parsed = MemoryUIHelpers.parseImport(rawInput)
        VStack(alignment: .leading, spacing: 14) {
            Text("Import Memory")
                .font(.title3.weight(.semibold))
            Text("Copy the export prompt into another assistant, then paste its JSON reply below.")
                .font(.callout)
                .foregroundStyle(.secondary)

            HStack {
                Button(copiedPrompt ? "Copied Prompt" : "Copy Export Prompt") {
                    SettingsFilePanels.copyToPasteboard(MemoryUIHelpers.importPrompt)
                    copiedPrompt = true
                }
                Spacer()
                if !rawInput.isEmpty {
                    Text("\(parsed.entries.count) ready · \(parsed.skipped) skipped")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }

            TextEditor(text: $rawInput)
                .font(.caption.monospaced())
                .frame(minHeight: 160)
                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color(nsColor: .separatorColor)))

            if let parseErr = parsed.error {
                Text(parseErr).font(.callout).foregroundStyle(.red)
            }
            if let error {
                Text(error).font(.callout).foregroundStyle(.red)
            }

            HStack {
                Spacer()
                Button("Cancel", action: onDone)
                Button(importing ? "Importing…" : "Import \(parsed.entries.count)") {
                    importing = true
                    error = nil
                    Task {
                        defer { importing = false }
                        do {
                            _ = try await onImport(parsed.entries)
                            onDone()
                        } catch {
                            self.error = settingsErrorText(error)
                        }
                    }
                }
                .buttonStyle(.borderedProminent)
                .disabled(importing || parsed.entries.isEmpty || parsed.error != nil)
            }
        }
        .padding(20)
        .frame(width: 560, height: 420)
    }
}
