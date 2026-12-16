import SwiftUI
import VesperCore

struct SettingsSpacesPane: View {
    let aux: SettingsContext
    @Bindable var navigation: SettingsNavigation

    @State private var busy = false
    @State private var errorMessage: String?

    private var store: QueryStore? { aux.store }

    var body: some View {
        let spacesEntry = store?.entry(API.listChatSpaces())
        let spaces = spacesEntry?.data?.spaces ?? []
        let selectedSpace = spaces.first(where: { $0.id == navigation.spaceId }) ?? spaces.first

        SettingsScrollContainer {
            SettingsPaneHeader(
                "Spaces",
                subtitle: "Per-space memory and isolation settings."
            ) {
                Button("New Space") {
                    aux.openInMainWindow("/spaces/new")
                }
            }

            if let errorMessage {
                SettingsBanner(tone: .blocked, title: "Space action failed", message: errorMessage)
            }

            if spacesEntry?.hasData == true {
                if spaces.isEmpty {
                    SettingsCard("No spaces yet") {
                        Text("Create a space to keep separate memory for a topic or repository.")
                            .font(.callout)
                            .foregroundStyle(.secondary)
                        Button("Create Space") { aux.openInMainWindow("/spaces/new") }
                            .buttonStyle(.borderedProminent)
                    }
                } else if let space = selectedSpace {
                    SettingsCard("Space memory") {
                        Picker("Space", selection: Binding(
                            get: { space.id },
                            set: { navigation.spaceId = $0 }
                        )) {
                            ForEach(spaces, id: \.id) { sp in
                                Text(sp.memoryCount > 0 ? "\(sp.name) (\(sp.memoryCount))" : sp.name).tag(sp.id)
                            }
                        }
                        .frame(width: 280)

                        HStack {
                            VStack(alignment: .leading, spacing: 3) {
                                Text(space.spaceMemory
                                     ? "Chats in \(space.name) store memories isolated to this space."
                                     : "Space memory is off: chats here use your general memory.")
                                    .font(.callout)
                                    .foregroundStyle(.secondary)
                            }
                            Spacer()
                            Button("Open \(space.name)") {
                                aux.openInMainWindow("/spaces/\(space.id)")
                            }
                        }

                        Divider()

                        SpaceMemoryListView(aux: aux, spaceId: space.id, errorMessage: $errorMessage)
                    }
                }
            } else if spacesEntry?.isFetching == true {
                SettingsCard { ProgressView("Loading spaces…") }
            } else {
                SettingsUnavailableCard(title: "Couldn't load spaces", error: spacesEntry?.error) {
                    Task { await store?.refetch(API.listChatSpaces()) }
                }
            }
        }
        .task {
            store?.load(API.listChatSpaces())
        }
    }
}

private struct SpaceMemoryListView: View {
    let aux: SettingsContext
    let spaceId: String
    @Binding var errorMessage: String?

    private var store: QueryStore? { aux.store }

    var body: some View {
        let req = API.listMemories(spaceId: spaceId)
        let entry = store?.entry(req)

        Group {
            if let list = entry?.data {
                if list.memories.isEmpty {
                    Text("No memories stored in this space yet.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                } else {
                    ForEach(list.memories, id: \.id) { m in
                        HStack(alignment: .top) {
                            VStack(alignment: .leading, spacing: 2) {
                                HStack(spacing: 6) {
                                    Text(m.title).font(.callout.weight(.medium))
                                    SettingsBadge(label: shSetMemoryTypeLabel(t: m.type), tone: .neutral)
                                }
                                if !m.summary.isEmpty {
                                    Text(m.summary).font(.caption).foregroundStyle(.secondary)
                                }
                            }
                            Spacer()
                            Button("Delete") { deleteMemory(m, req: req) }
                                .foregroundStyle(.red)
                                .buttonStyle(.borderless)
                        }
                        Divider()
                    }
                }
            } else if entry?.isFetching == true {
                ProgressView().controlSize(.small)
            } else {
                Text("Could not load space memory.").font(.caption).foregroundStyle(.secondary)
            }
        }
        .task(id: spaceId) {
            store?.load(req)
        }
    }

    private func deleteMemory(_ m: API.Memory, req: APIRequest<API.MemoryList>) {
        guard SettingsFilePanels.confirm(
            title: "Delete “\(m.title)”?",
            message: "Chats in this space will no longer recall this memory.",
            confirmLabel: "Delete"
        ) else { return }
        guard let store else { return }
        Task {
            do {
                _ = try await store.mutate(API.deleteMemory(id: m.id))
                await store.refetch(req)
            } catch {
                errorMessage = settingsErrorText(error)
            }
        }
    }
}
