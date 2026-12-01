import PhotosUI
import SwiftUI
import UIKit
import VesperCore

// MARK: - Chat List

struct ChatListView: View {
    let connection: CompanionConnectionManager

    @State private var chats: [API.ChatSession] = []
    @State private var personas: [API.Persona] = []
    @State private var spaces: [API.ChatSpace] = []
    @State private var selectedPersonaId = ""
    @State private var selectedSpaceId = ""
    @State private var showArchived = false
    @State private var searchQuery = ""
    @State private var searchHits: [API.ChatSearchHit] = []
    @State private var searching = false
    @State private var loading = false
    @State private var errorMessage: String?
    @State private var showNewChat = false
    @State private var createdChatId: String?
    @State private var navigationPath = NavigationPath()

    private var trimmedSearch: String {
        searchQuery.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private var hasActiveFilters: Bool {
        !selectedPersonaId.isEmpty || !selectedSpaceId.isEmpty || showArchived
    }

    private var displayedChats: [API.ChatSession] {
        CompanionChatFilterLogic.localFilter(chats, query: trimmedSearch)
    }

    var body: some View {
        NavigationStack(path: $navigationPath) {
            List {
                if let errorMessage {
                    Text(errorMessage)
                        .font(.callout)
                        .foregroundStyle(.red)
                }

                if !personas.isEmpty || !spaces.isEmpty || showArchived {
                    Section {
                        filterChipsBar
                            .listRowInsets(EdgeInsets(top: 4, leading: 12, bottom: 4, trailing: 12))
                            .listRowBackground(Color.clear)
                    }
                }

                if trimmedSearch.count >= 2 {
                    Section(searching ? "Searching messages…" : "Message matches (\(searchHits.count))") {
                        if searchHits.isEmpty && !searching {
                            Text("No messages matched “\(trimmedSearch)”.")
                                .font(.callout)
                                .foregroundStyle(.secondary)
                        } else {
                            ForEach(searchHits, id: \.messageId) { hit in
                                NavigationLink(value: CompanionChatFilterLogic.NavigationTarget(
                                    chatId: hit.chatId,
                                    initialTitle: hit.chatTitle.isEmpty ? "Chat" : hit.chatTitle,
                                    focusMessageId: hit.messageId
                                )) {
                                    SearchHitRow(hit: hit)
                                }
                            }
                        }
                    }
                }

                Section(trimmedSearch.count >= 2 ? "Chats" : "") {
                    if displayedChats.isEmpty && !loading {
                        ContentUnavailableView(
                            hasActiveFilters || !trimmedSearch.isEmpty ? "No Matching Chats" : "No Chats Yet",
                            systemImage: "bubble.left.and.bubble.right",
                            description: Text(
                                hasActiveFilters || !trimmedSearch.isEmpty
                                    ? "Try clearing a filter or searching for something else."
                                    : "Tap + to start a conversation with one of your personas."
                            )
                        )
                    } else {
                        ForEach(displayedChats, id: \.id) { chat in
                            NavigationLink(value: CompanionChatFilterLogic.NavigationTarget(
                                chatId: chat.id,
                                initialTitle: chat.title.isEmpty ? "Chat" : chat.title
                            )) {
                                ChatRow(chat: chat)
                            }
                        }
                    }
                }
            }
            .navigationTitle(showArchived ? "Archived Chats" : "Chats")
            .searchable(text: $searchQuery, prompt: "Search chats & messages")
            .navigationDestination(for: CompanionChatFilterLogic.NavigationTarget.self) { target in
                ChatDetailView(
                    connection: connection,
                    chatId: target.chatId,
                    initialTitle: target.initialTitle,
                    initialMessageId: target.focusMessageId
                )
            }
            .navigationDestination(for: String.self) { chatId in
                ChatDetailView(
                    connection: connection,
                    chatId: chatId,
                    initialTitle: chats.first(where: { $0.id == chatId })?.title ?? "Chat"
                )
            }
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button {
                        showNewChat = true
                    } label: {
                        Image(systemName: "square.and.pencil")
                    }
                    .disabled(connection.apiClient == nil)
                }
            }
            .refreshable { await load() }
            .onChange(of: AppRouter.shared.pendingChat, initial: true) { _, target in
                guard let target else { return }
                navigationPath = NavigationPath([target])
                AppRouter.shared.pendingChat = nil
            }
            .task(id: "\(connection.state)|\(selectedPersonaId)|\(selectedSpaceId)|\(showArchived)") {
                await load()
            }
            .task(id: trimmedSearch) {
                await runSearch(query: trimmedSearch)
            }
            .onChange(of: connection.eventVersion) { _, _ in
                Task { await load(silent: true) }
            }
            .sheet(isPresented: $showNewChat) {
                NewChatSheet(
                    connection: connection,
                    spaceId: selectedSpaceId.isEmpty ? nil : selectedSpaceId,
                    defaultPersonaId: selectedPersonaId.isEmpty ? nil : selectedPersonaId
                ) { chat in
                    showNewChat = false
                    createdChatId = chat.id
                    Task { await load(silent: true) }
                }
            }
            .navigationDestination(item: $createdChatId) { chatId in
                ChatDetailView(
                    connection: connection,
                    chatId: chatId,
                    initialTitle: chats.first(where: { $0.id == chatId })?.title ?? "Chat"
                )
            }
        }
    }

    private var filterChipsBar: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                if !personas.isEmpty {
                    let activePersonaName = personas.first(where: { $0.id == selectedPersonaId })?.name
                    Menu {
                        Button("All personas") { selectedPersonaId = "" }
                        Divider()
                        ForEach(personas, id: \.id) { p in
                            Button {
                                selectedPersonaId = p.id
                            } label: {
                                if selectedPersonaId == p.id {
                                    Label(p.name, systemImage: "checkmark")
                                } else {
                                    Text(p.name)
                                }
                            }
                        }
                    } label: {
                        filterPill(
                            icon: "person.2",
                            label: activePersonaName ?? "Persona",
                            active: activePersonaName != nil
                        )
                    }
                }

                if !spaces.isEmpty {
                    let activeSpaceName = spaces.first(where: { $0.id == selectedSpaceId })?.name
                    Menu {
                        Button("All spaces") { selectedSpaceId = "" }
                        Divider()
                        ForEach(spaces, id: \.id) { s in
                            Button {
                                selectedSpaceId = s.id
                            } label: {
                                if selectedSpaceId == s.id {
                                    Label(s.name, systemImage: "checkmark")
                                } else {
                                    Text(s.name)
                                }
                            }
                        }
                    } label: {
                        filterPill(
                            icon: "square.stack.3d.up",
                            label: activeSpaceName ?? "Space",
                            active: activeSpaceName != nil
                        )
                    }
                }

                Button {
                    showArchived.toggle()
                } label: {
                    filterPill(
                        icon: "archivebox",
                        label: "Archived",
                        active: showArchived
                    )
                }
                .buttonStyle(.plain)

                if hasActiveFilters {
                    Button("Clear") {
                        selectedPersonaId = ""
                        selectedSpaceId = ""
                        showArchived = false
                    }
                    .font(.caption.weight(.medium))
                    .foregroundStyle(Color.accentColor)
                }
            }
        }
    }

    private func filterPill(icon: String, label: String, active: Bool) -> some View {
        HStack(spacing: 5) {
            Image(systemName: icon)
                .font(.caption2)
            Text(label)
                .font(.caption.weight(active ? .semibold : .regular))
                .lineLimit(1)
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        .foregroundStyle(active ? Color.accentColor : Color.secondary)
        .background(
            active ? Color.accentColor.opacity(0.14) : Color(.secondarySystemBackground),
            in: Capsule()
        )
    }

    private func load(silent: Bool = false) async {
        let listReq = CompanionChatFilterLogic.listRequest(
            archived: showArchived,
            personaId: selectedPersonaId,
            spaceId: selectedSpaceId
        )
        if chats.isEmpty, let cached = connection.queryStore.entry(listReq).data {
            chats = cached.chats
        }
        if personas.isEmpty, let cachedPersonas = connection.queryStore.entry(API.listPersonas()).data {
            personas = cachedPersonas.personas
        }
        if spaces.isEmpty, let cachedSpaces = connection.queryStore.entry(API.listChatSpaces()).data {
            spaces = cachedSpaces.spaces
        }
        guard connection.apiClient != nil else { return }
        if !silent { loading = true }
        defer { loading = false }

        async let chatsEntry = connection.queryStore.refetch(listReq)
        async let personasEntry = personas.isEmpty ? connection.queryStore.refetch(API.listPersonas()) : nil
        async let spacesEntry = spaces.isEmpty ? connection.queryStore.refetch(API.listChatSpaces()) : nil

        let (loadedChats, loadedPersonas, loadedSpaces) = await (chatsEntry, personasEntry, spacesEntry)
        if let data = loadedChats.data {
            chats = data.chats
            errorMessage = nil
        } else if !silent, let err = loadedChats.error {
            errorMessage = err.userMessage
        }
        if let pData = loadedPersonas?.data { personas = pData.personas }
        if let sData = loadedSpaces?.data { spaces = sData.spaces }
    }

    private func runSearch(query: String) async {
        guard query.count >= 2, let client = connection.apiClient else {
            searchHits = []
            searching = false
            return
        }
        searching = true
        try? await Task.sleep(for: .milliseconds(220))
        guard !Task.isCancelled else { return }
        defer { searching = false }
        if let resp = try? await client.send(API.searchChats(q: query)) {
            searchHits = resp.hits
        }
    }
}

private struct SearchHitRow: View {
    let hit: API.ChatSearchHit

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 6) {
                Text(hit.chatTitle.isEmpty ? "Untitled chat" : hit.chatTitle)
                    .font(.subheadline.weight(.semibold))
                    .lineLimit(1)
                if let persona = hit.personaName, !persona.isEmpty {
                    Text(persona)
                        .font(.caption2)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(Color.secondary.opacity(0.14), in: Capsule())
                        .foregroundStyle(.secondary)
                }
            }
            Text(CompanionChatFilterLogic.cleanSearchSnippet(hit.snippet))
                .font(.caption)
                .foregroundStyle(.secondary)
                .lineLimit(2)
        }
        .padding(.vertical, 2)
    }
}

struct ChatRow: View {
    let chat: API.ChatSession

    var body: some View {
        HStack(spacing: 10) {
            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 6) {
                    Text(chat.title.isEmpty ? "Untitled chat" : chat.title)
                        .font(.body.weight(chat.unread > 0 ? .semibold : .regular))
                        .lineLimit(1)
                    if chat.temporary == true {
                        Image(systemName: "eye.slash")
                            .font(.caption2)
                            .foregroundStyle(.secondary)
                    }
                    if chat.state == .running {
                        ProgressView()
                            .controlSize(.mini)
                    }
                }
                HStack(spacing: 6) {
                    Text(chat.persona?.name ?? chat.agent.name)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    if let spaceName = chat.space?.name, !spaceName.isEmpty {
                        Text("· \(spaceName)")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    } else if let project = chat.project, !project.isEmpty {
                        Text("· \(project)")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }
            }
            Spacer()
            if chat.unread > 0 {
                Text("\(chat.unread)")
                    .font(.caption2.bold())
                    .padding(.horizontal, 7)
                    .padding(.vertical, 2)
                    .background(Color.accentColor, in: Capsule())
                    .foregroundStyle(.white)
            }
        }
        .padding(.vertical, 2)
    }
}
